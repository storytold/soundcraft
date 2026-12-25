//! Crash-recovery copies of open sessions, one folder each, written in the background, and the
//! recovery of the ones left behind with unsaved work.

use crate::io::{Recording, followed_from, name_part, open_session_linked, sanitize_name, take_file, take_header, take_part};
use crate::{Engine, EngineError, Result};
use craft_audio::{BitDepth, EncodeOptions};
use soundcraft_model::{Session, SourceAudio, SourceId};
use soundcraft_time::MAX_POSITION;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime};

mod history {
    //! Immutable, numbered crash checkpoints. Only the writer that allocated a
    //! generation can retire it. A directory rename publishes all its parts together.
    use super::{Anchor, LINKS, Leftover, ORIGIN, ORIGIN_LEN, RECORDING, SESSION, io_error, saved_name, saved_since, write_synced};
    use crate::{EngineError, Result};
    use std::collections::{BTreeSet, VecDeque};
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
                let Some(current) = checked(&self.dir).filter(|c| c.digest == self.digest) else { return Ok(false) };
                let files = [ORIGIN, ORIGIN_LEN, DIGEST, LINKS]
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
        started: Option<std::time::Instant>,
        // Both the flat session and a checkpoint taken over by another
        // project can outlive the numbered versions that share their media.
        mirrored: BTreeSet<String>,
        protected: BTreeSet<String>,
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
        fs::File::open(dir).and_then(|f| f.sync_all()).map_err(|e| io_error(dir, e))?;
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
            let links = serde_json::to_string(&[anchor]).map_err(|err| EngineError::Io(err.to_string()))?;
            let sum = digest(text, origin, plan, Some(origin_len), Some(&links));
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
                write(LINKS, &links)?;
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
            self.live.push_back(Version { elapsed, dir: committed, digest: sum, media, remaining: None });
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

        fn owns(&self, left: &Leftover) -> bool {
            let written = self.live.iter().rev().map(|v| (v.dir.clone(), Some(&v.digest)));
            written.eq(left.versions().map(|l| (l.location(), l.digest.as_ref())))
        }

        // Called even for duplicate submissions. A failed sync or removal must
        // leave its owner in the queue until directory changes are durable.
        pub(super) fn finish(&mut self, dir: &Path) -> Result<()> {
            sync(dir)?;
            while self.live.len() > KEEP {
                // Complete an interrupted removal before choosing another one.
                let index = self
                    .live
                    .iter()
                    .position(|v| v.remaining.is_some())
                    .unwrap_or_else(|| retirement(&self.live.iter().map(|v| v.elapsed).collect::<Vec<_>>()));
                let Some(old) = self.live.get_mut(index) else { break };
                let retired = old.retire()?;
                sync(dir)?;
                let Some(old) = self.live.remove(index) else { break };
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
        snapshot_with_text(path, &crate::io::read_session_text(path.join(SESSION)).ok()?)
    }

    fn snapshot_with_text(path: &Path, text: &str) -> Option<Checkpoint> {
        let origin = read_small(&path.join(ORIGIN))?;
        let len = path.join(ORIGIN_LEN);
        let length = if len.try_exists().ok()? { Some(read_small(&len)?) } else { None };
        let plan = if path.join(RECORDING).try_exists().ok()? { read_small(&path.join(RECORDING)).filter(|s| !s.is_empty())? } else { String::new() };
        let links = path.join(LINKS);
        let links = if links.try_exists().ok()? { Some(read_small(&links)?) } else { None };
        let sum = digest(text, &origin, &plan, length.as_deref(), links.as_deref());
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
                    || !(matches!(name, SESSION | ORIGIN | ORIGIN_LEN | RECORDING | DIGEST | LINKS)
                        || allow_markers && matches!(name, "saved" | ".saved.tmp" | ".DS_Store"))
                {
                    return None;
                }
            }
            Some(())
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
                && read_small(&folder.join(DIGEST))? == snapshot_with_text(folder, &mirror)?.digest)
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
                        || matches!(name, SESSION | ORIGIN | ORIGIN_LEN | RECORDING | LINKS | super::TAKE_FOLDERS | ".DS_Store")
                        || marker == "lock" && matches!(name, "saved" | ".saved.tmp")
                        || self.number != 0
                            && matches!(
                                name,
                                "session.tmp" | "origin.tmp" | "origin-length.tmp" | "recording.tmp" | "links.tmp" | "take-folders.tmp"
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
            self.check_copies(writer.is_none())
        }

        fn check_copies(&self, allow_markers: bool) -> Option<()> {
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
            // For a verified truncated newest version its audio is listed
            // in the mirror, not necessarily in the previous good version.
            let fallback = (!self.latest && self.number != 0).then(|| self.dir.clone());
            for folder in self.versions().map(Self::location).chain(fallback) {
                if folder != self.dir {
                    Self::version_files(&folder, allow_markers)?;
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
                    if entry.file_name() != ".DS_Store" && !paths.contains(&entry.path()) {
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
                    && let Some(n) = entry.file_name().to_str().and_then(Self::version_id)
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
                let name = saved_name(&session)
                    .or_else(|| (number == 0 && index == 0).then(|| dir.file_name().unwrap_or_default().to_string_lossy().into_owned()))?;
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
/// The plan of a recording still running when the folder was written.
const RECORDING: &str = "recording.json";
/// The folders that recording's session has recorded into since it started: saving the session
/// somewhere else meanwhile leaves the running takes where they were begun.
const TAKE_FOLDERS: &str = "take-folders.json";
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
        let writer =
            Writer { root, failure: Arc::clone(&failure), folder: None, pending: None, take_folders: Vec::new(), last: None, written: Ok(()) };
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
    /// Where the takes of the recording still running can be (see [`TAKE_FOLDERS`]).
    take_folders: Vec<PathBuf>,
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
                Ok(Job::Write(session, origin, recording)) => {
                    // Noted for every change handed over, as only the newest of them is written.
                    if recording.is_some() {
                        let folder = take_folder(&self.root, &session.name, origin.as_deref());
                        if !self.take_folders.contains(&folder) {
                            self.take_folders.push(folder);
                        }
                    }
                    self.pending = Some((session, origin, recording));
                }
                Ok(Job::Flush(reply)) => {
                    self.write_pending();
                    let _ = reply.send(self.written.clone());
                }
                Ok(Job::Close(keep)) => {
                    if keep {
                        self.write_pending();
                    }
                    self.pending = None;
                    self.take_folders.clear();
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
            let Some(a) = &mut self.folder else { return Ok(()) };
            // Before the plan, so a crash in between never leaves a plan without its folders.
            if let Some(r) = &recording {
                // (JSON holds no name that isn't UTF-8: a folder left out costs its takes, not the autosave)
                let folders: Vec<&PathBuf> = self.take_folders.iter().filter(|d| d.to_str().is_some()).collect();
                let folders = serde_json::to_string(&folders).map_err(|err| EngineError::Io(err.to_string()))?;
                if let Err(err) = write_atomically(&a.dir.join(TAKE_FOLDERS), folders.as_bytes()) {
                    // With a take that only the new list would lead recovery to, the last
                    // autosave stays as it is: it can still place that take. Otherwise the
                    // failure is only reported, as the plan must not wait on a list it doesn't
                    // use (a take in a Media Folder is found without one).
                    let found = named_take_folders(&a.dir, &session.name, origin.as_deref());
                    if r.takes.iter().any(|t| !take_file(&t.path).1 && !t.path.parent().is_some_and(|d| found.iter().any(|f| f == d))) {
                        return Err(err);
                    }
                    report(&self.failure, err.to_string());
                }
            }
            a.write(&session, origin.as_deref(), recording.as_ref())?;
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
    /// The session file it was saved to, empty for none. Missing from anchors written before it
    /// was kept.
    #[serde(default)]
    saved_to: Option<String>,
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

    fn anchor(self, from: Option<String>, saved_to: &str) -> Anchor {
        Anchor { len: self.len, hash: self.hash, from, saved_to: Some(saved_to.to_owned()) }
    }
}

/// The session files of the snapshot in `dir`, as its [`Anchor`] names them: the one its relative
/// paths are taken from (none for a snapshot holding none, or one whose anchor is missing or
/// unreadable, so its paths are never taken from another snapshot's folder), and the one it was
/// saved to (`origin` where no anchor says). A folder written before anchors had a file of their
/// own names the session it came from.
fn snapshot_links(dir: &Path, origin: Option<&str>) -> (Option<PathBuf>, Option<PathBuf>) {
    let origin = origin.map(PathBuf::from);
    let anchors = match std::fs::read_to_string(dir.join(LINKS)) {
        Ok(anchors) => anchors,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return (origin.clone(), origin),
        Err(_) => return (None, origin),
    };
    let anchor = Stamp::of_file(&dir.join(SESSION)).and_then(|stamp| {
        let anchors: Vec<Anchor> = serde_json::from_str(&anchors).ok()?;
        anchors.into_iter().find(|a| (a.len, a.hash) == (stamp.len, stamp.hash))
    });
    let Some(anchor) = anchor else { return (None, origin) };
    let saved_to = anchor.saved_to.map_or(origin, |to| Some(PathBuf::from(to)).filter(|to| !to.as_os_str().is_empty()));
    (anchor.from.map(PathBuf::from), saved_to)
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
    _active: ActiveFolder,
    lock: std::fs::File,
    copies: BTreeMap<SourceId, (Weak<SourceAudio>, String)>,
    next: u64,
    /// A recording's plan is in the folder.
    recording: bool,
    history: history::History,
    /// The anchor of the snapshot in the folder.
    anchor: Option<Anchor>,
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
            anchor: None,
        })
    }

    /// Write `session`, opened from the session file `origin`, and the plan of the `recording`
    /// running in it. Audio saved with it is referenced where it is; audio that exists only in
    /// memory is copied, once per recording or render.
    fn write(&mut self, session: &Session, origin: Option<&str>, recording: Option<&Recording>) -> Result<()> {
        // Relative paths mean the folder this state of the session was saved in, which isn't the one of
        // `origin` when Undo went back past a Save As.
        // The anchor is text: a folder whose name isn't valid Unicode can't be named by it, so
        // nothing is kept relative to it and the audio is copied.
        let links = session.folder.as_ref().and_then(|f| std::path::absolute(f.join(SESSION)).ok()).or_else(|| origin.map(PathBuf::from));
        let links = links.filter(|l| l.to_str().is_some());
        let base = links.as_deref().and_then(Path::parent).and_then(|p| std::path::absolute(p).ok());
        let audio_dir = self.dir.join("Audio Files");
        let mut s = session.clone();
        // Recovery opens the stored paths from the session file `links` names, and a full path also
        // from the one being saved to.
        let home = links.clone().unwrap_or_else(|| self.dir.join(SESSION));
        let opens = |path: &str| crate::io::stored_path(path, followed_from(path, &home, origin.map(Path::new))).is_ok();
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
        let mut stamp = Stamp::new();
        stamp.add(text.as_bytes());
        let anchor = stamp.anchor(links.and_then(|l| l.into_os_string().into_string().ok()), origin.unwrap_or_default());
        let origin = origin.unwrap_or_default();
        let prepare = (|| {
            if !fresh.is_empty() {
                history::sync(&audio_dir)?;
            }
            let plan = recording.map(serde_json::to_string).transpose().map_err(|err| EngineError::Io(err.to_string()))?.unwrap_or_default();
            let media = copies.values().map(|(_, name)| name.clone()).collect();
            self.history.publish(&self.dir, &text, (origin, &origin_len), &plan, &anchor, media)?;
            Ok::<_, EngineError>(plan)
        })();
        let plan = prepare.inspect_err(|_| {
            for (name, _) in &fresh {
                let _ = std::fs::remove_file(audio_dir.join(name));
            }
        })?;
        self.copies = copies;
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

    /// Keep the writer lock through cleanup. A project may have been saved
    /// here while the session was open, including inside an old checkpoint.
    fn discard(self) {
        if let Some(left) = Leftover::newest(self.dir.clone()) {
            if left.owned_contents(Some(&self.history)).is_some() {
                let _ = discard_locked(&left, self.lock);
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

pub(crate) enum Recovery {
    Complete(Leftover),
    MissingAudio(Leftover),
}

impl Recovery {
    pub(crate) fn saved(&self, path: &Path, session: &Session) -> bool {
        match self {
            Self::Complete(left) => left.retire_saved(path, session),
            // Never delete a partially recovered history. Acknowledge only
            // the exact version we opened, under the same lock as discard.
            Self::MissingAudio(left) => left.lock_current().is_some_and(|_lock| left.mark_saved()),
        }
    }
}

impl Leftover {
    /// The newest published checkpoint or a complete, unnumbered legacy autosave.
    pub fn is_latest(&self) -> bool {
        self.latest
    }

    /// Called only after a fresh autosave has captured a complete recovery.
    /// Keep a history, a fallback, and any source still using the old folder.
    pub fn retire_replaced(&self, e: &Engine) -> Result<()> {
        if self.number != 1 || !self.earlier.is_empty() || !matches!(&e.recovered, Some(Recovery::Complete(left)) if left == self) {
            return Ok(());
        }
        let Some(lock) = self.lock_current() else { return Ok(()) };
        if self.independent(None, e.session()) {
            discard_locked(self, lock)?;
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
        let lock = std::fs::OpenOptions::new().write(true).open(self.dir.join(self.marker())).ok()?;
        lock.try_lock().ok()?;
        let mut current = Self::newest(self.dir.clone())?;
        // Saving the project can turn this same checkpoint into a copy.
        // Compare everything else, including the verified earlier versions.
        if self.latest {
            current.copy = self.copy;
        }
        if current != *self {
            return None;
        }
        self.owned_contents(None)?;
        Some(lock)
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
        } else if matches!(dir.join(SESSION).try_exists(), Ok(false)) && holds_no_work(&dir) {
            // A crash before publication can leave metadata and an empty
            // audio directory. Never remove an unreadable session or take.
            drop(lock);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
    out.sort_by_key(|l| std::cmp::Reverse(l.saved));
    out
}

/// The autosave folder `dir`, which has no session file, is certain to hold no work: only the files
/// that say which session it was for and where its takes were going, and no audio. Anything else
/// counts as work, such as the `session.tmp` a crash leaves just before it becomes the session
/// file, and so does a folder that can't be listed.
fn holds_no_work(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    for entry in entries {
        let Ok(entry) = entry else { return false };
        let name = entry.file_name();
        let empty = match name.to_str() {
            Some(
                LOCK | "lock" | ORIGIN | ORIGIN_LEN | LINKS | TAKE_FOLDERS | "origin.tmp" | "origin-length.tmp" | "links.tmp" | "take-folders.tmp",
            ) => entry.file_type().is_ok_and(|t| t.is_file()),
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
    read: impl FnOnce(&mut Engine, &Path, &Path, Option<&Path>) -> Result<Vec<String>>,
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
        r.set_media_catalog(e.media_catalog.clone());
        r.catalog_index = e.catalog_index.clone();
        r.defer_catalog = e.defer_catalog;
    }
    left.validate()?;
    let folder = left.location();
    let session = folder.join(SESSION);
    let (links, saved_to) = snapshot_links(&folder, left.origin.as_deref());
    let base = links.as_deref().unwrap_or(&session);
    let mut missing = read(&mut r, &session, base, saved_to.as_deref())?;
    let missing_sources = missing.len();
    let mut s = r.session().clone();
    let mut keep_plan = None;
    let unfinished = if left.recording { unfinished_takes(e, left, base, &s, &mut missing, &mut keep_plan) } else { None };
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
        // A pending or skipped take still needs the normal retry. A plan
        // whose takes were all placed doesn't prevent saving missing sources.
        if left.is_latest() && keep_plan.is_none() && missing.len() == missing_sources {
            e.recovered = Some(Recovery::MissingAudio(left.clone()));
        }
    } else if left.is_latest() {
        e.recovered = Some(Recovery::Complete(left.clone()));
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

/// The takes of the recording `left` holds the plan of, repaired, minus those already in `s`
/// (a relative path in `s` is from `links`, the session file it was opened by).
/// A take that filled its first file goes on in the next ones ([`take_part`]): all of them are
/// taken, in order, up to the first that holds nothing. A file already in `s` (Stop placed it
/// before a later one couldn't be read) isn't repaired; when a later file of its take is taken,
/// so is it, and it is returned with the files already placed: it only holds its place in the
/// take, for the files after it to go where they were recorded. A take file the plan names that
/// isn't a take SoundCraft recorded, in a folder it records into (for `e`, in its Media
/// Folders), is left untouched and added to `skipped`, and ends its take there. So does a Media
/// Folder that isn't available while its take's next part is looked for ([`next_part`]). For a
/// Media Folder take, `keep_plan` says why a later recovery may still place it ([`why_kept`]); it
/// stays empty when none can. When the plan's start lies beyond ±[`MAX_POSITION`], none of its
/// takes is placed: each is added to `skipped`, its file untouched, and `None` is returned.
fn unfinished_takes(
    e: &Engine,
    left: &Leftover,
    links: &Path,
    s: &Session,
    skipped: &mut Vec<String>,
    keep_plan: &mut Option<PlanKept>,
) -> Option<(Recording, Vec<(soundcraft_model::TrackId, PathBuf)>, Vec<PathBuf>)> {
    let Some(plan) = unfinished_plan(left) else {
        skipped.push("Could not read the recording plan".to_string());
        return None;
    };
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
    // A path still relative is from the session file the recovery opened it by.
    let known: Vec<PathBuf> = s
        .sources
        .iter()
        .filter(|src| s.pool.get(src.id).is_some())
        .filter_map(|src| std::fs::canonicalize(crate::io::stored_path(&src.path, links).unwrap_or_else(|_| PathBuf::from(&src.path))).ok())
        .collect();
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
                match repair_take(&path, &file, folders, t.channels, plan.rate, true) {
                    Ok(frames) if frames > 0 => {
                        for done in known_run.drain(..) {
                            takes.push((t.track, done.clone()));
                            placed.push(done);
                        }
                        takes.push((t.track, path.clone()));
                    }
                    Ok(_) => break,
                    Err(err) => {
                        if in_media && keep_plan.is_none() && (drive_away(e, &file) || !deleted_from_connected_folder(&path, &file, &err)) {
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
fn named_take_folders(dir: &Path, name: &str, origin: Option<&str>) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> =
        std::fs::read_to_string(dir.join(TAKE_FOLDERS)).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    // Takes only ever go into a folder of this name: a damaged list opens no other to recovery.
    folders.retain(|d| d.file_name().is_some_and(|name| name == "Audio Files"));
    if let Some(root) = dir.parent() {
        folders.push(take_folder(root, name, None));
        folders.push(take_folder(root, name, origin));
        folders.push(root.join(name_part(name)).join("Audio Files"));
    }
    folders
}

/// The folders the takes of `left`'s recording can be in: where its session would record now, and
/// everywhere it has recorded into since that recording started.
fn take_folders(left: &Leftover) -> Vec<PathBuf> {
    named_take_folders(&left.dir, &left.name, left.origin.as_deref()).into_iter().filter_map(|d| std::fs::canonicalize(d).ok()).collect()
}

/// Make the header of the take recorded at `path`, which is at `file` now, cover all the audio in
/// it, and cut the file to whole frames, dropping a partial last frame; returns its frames. The
/// recorder rewrites the header only every second, so a crash leaves up to a second uncovered.
/// Only a regular file in one of `folders` that starts with the header the recorder writes, and
/// that may be written where automation folders are in force, is touched. The header is put back
/// as it was should writing the new one fail. `sync`: whether to wait until the file is on disk;
/// Stop doesn't, as that waits for all the audio the system still holds for the file.
fn repair_take(path: &Path, file: &Path, folders: &[PathBuf], channels: usize, rate: u32, sync: bool) -> std::io::Result<u64> {
    let refuse = |why: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, why.to_string());
    if !std::fs::symlink_metadata(file)?.file_type().is_file() {
        return Err(refuse("not a regular file"));
    }
    let folder = file.parent().and_then(|d| std::fs::canonicalize(d).ok());
    if !folder.is_some_and(|d| folders.contains(&d)) {
        return Err(refuse("not in a folder SoundCraft records into"));
    }
    // The file is rewritten: reading it isn't enough when automation folders are in force.
    crate::file_access::check_write(file).map_err(|why| std::io::Error::new(std::io::ErrorKind::PermissionDenied, why))?;
    // A WAV header holds no more channels than this: the plan is damaged.
    let channels = u16::try_from(channels).map_err(|_| refuse("not a take SoundCraft recorded"))?;
    let header = |frames| take_header(path, rate, channels, frames);
    let block = u64::from(channels.max(1)) * 4;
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
    rewrite_header(&mut f, &head, &header(frames)?)?;
    // Without the start of a frame it ends in.
    f.set_len(expected.len() as u64 + frames * block)?;
    if sync {
        f.sync_all()?;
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
    repair_take(path, file, &folder, channels, rate, false).map(drop)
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
    discard_locked(left, lock)
}

fn discard_locked(left: &Leftover, lock: std::fs::File) -> Result<()> {
    let removed = std::fs::remove_dir_all(&left.dir);
    drop(lock);
    finish_discard(&left.dir, removed)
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
        let (links, saved_to) = snapshot_links(&a.dir, Some(&later));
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
            let plan = Recording { start: 48_000, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path: file, channels: 1 }] };
            let root = dir.join("Plan");
            let mut a = Autosave::create(&root, "Vox").unwrap();
            a.write(t.session(), Some(&song), Some(&plan)).unwrap();
            drop(a);
            let mut placed = Engine::default();
            recover(&mut placed, &leftovers(&root)[0]).unwrap();
            assert_eq!(placed.session().sources.len(), 1);
            let root = dir.join("PlanAgain");
            let mut a = Autosave::create(&root, "Vox").unwrap();
            a.write(placed.session(), placed.path.as_deref(), Some(&plan)).unwrap();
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
        let takes = vec![crate::io::Take { track, path: take, channels: 1 }];
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(Recording { start: 0, pass: None, punch: None, rate: 48_000, takes }));
        drop(w);
        let mut r = Engine::default();
        recover(&mut r, &leftovers(&root)[0]).unwrap();
        assert_eq!(r.session().track(track).unwrap().clips().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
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
            let plan = Recording { start: 48_000, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path: take, channels: 1 }] };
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
            Recording { start: 48_000, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path, channels: 1 }] }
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
            rate: 48_000,
            takes: vec![Take { track, path: dir.0.join(folder).join("Audio Files/Vox_01.wav"), channels: 1 }],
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
            Recording { start: 48_000, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path, channels: 1 }] }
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
        let plan = Recording { start: 0, pass: None, punch: None, rate: 48_000, takes: Vec::new() };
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
        w.write(e.session_arc(), None, Some(Recording { start: 0, pass: None, punch: None, rate: 48_000, takes: Vec::new() }));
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
        let plan = Recording { start: 48_000, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path: take, channels: 1 }] };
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
        assert_eq!(placed.clips.len(), 2);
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
            let mut w = Writer {
                root: dir.0.join("Writer"),
                failure: Arc::clone(&failure),
                folder: None,
                pending,
                take_folders: Vec::new(),
                last: None,
                written: Ok(()),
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
                let mut writer = Autosave::create(&backups, "Song").unwrap();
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
        let (missing, _) = recover_with_reader(&mut earlier, &left.earlier()[0], |e, session, links, saved_to| {
            // The other instance saves after validation, before the first read.
            crate::io::save_session(&mut newest, path.to_str().unwrap())?;
            open_session_linked(e, session, links, saved_to)
        })
        .unwrap();
        assert!(missing.is_empty(), "{missing:?}");
        assert_eq!(levels(&earlier), [0.5]);
        assert!(left.dir.exists());
        crate::io::save_session(&mut newest, path.to_str().unwrap()).unwrap();
        assert!(!left.dir.exists(), "cleanup can retry after the reader releases the lock");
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
        let plan = Recording { start: 0, pass: None, punch: None, rate: 48_000, takes: Vec::new() };
        let mut a = Autosave::create(root, "Song").unwrap();
        a.write(e.session(), None, Some(&plan)).unwrap();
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
        for file in ["origin.tmp", "links.tmp", TAKE_FOLDERS, "take-folders.tmp"] {
            std::fs::write(cut_off.join(file), "").unwrap();
        }
        assert!(leftovers(&root.0).is_empty());
        assert!(!started.exists() && !cut_off.exists());
    }
}
