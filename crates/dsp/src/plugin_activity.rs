//! What hosted plugins are being asked to do right now, kept in a small file, so that when one takes
//! the program down with it, the next launch can name it.
//!
//! The plugin hosts call [`note`] just before they enter a plugin's code and drop the returned guard when
//! it comes back. Nothing is written until the desktop app calls [`start`]; helper processes and
//! command-line tools never do. Each running copy of the app holds a lock on its own file, which the
//! system releases however that copy ends, so [`take_previous`] tells a crashed copy from one that is
//! still running.
//!
//! Only names are kept: no paths, no session names. Never call [`note`] on the audio thread, it writes to
//! disk; a plugin that crashes while it processes audio is therefore not named here.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread::ThreadId;
use std::time::{Duration, SystemTime};

const EXTENSION: &str = "activity";
/// Longest plugin name kept, in characters.
const MAX_NAME: usize = 200;
/// Most of a file that is read back; the app itself writes far less.
const MAX_FILE: u64 = 64 * 1024;
/// An empty, unlocked file younger than this may belong to a copy that is just starting.
const SETTLED: Duration = Duration::from_secs(60);

/// What a plugin was asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Load,
    SetUp,
    RestoreState,
    SaveState,
    OpenWindow,
    CloseWindow,
}

impl Action {
    const ALL: [Action; 6] = [Action::Load, Action::SetUp, Action::RestoreState, Action::SaveState, Action::OpenWindow, Action::CloseWindow];

    fn word(self) -> &'static str {
        match self {
            Action::Load => "load",
            Action::SetUp => "set_up",
            Action::RestoreState => "restore_state",
            Action::SaveState => "save_state",
            Action::OpenWindow => "open_window",
            Action::CloseWindow => "close_window",
        }
    }
}

/// A plugin and what it was doing.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Note {
    pub plugin: String,
    /// `VST3`, `CLAP` or `Audio Unit`.
    pub format: String,
    pub action: Action,
}

struct Active {
    id: u64,
    thread: ThreadId,
    note: Note,
}

struct Journal {
    file: File,
    path: PathBuf,
    active: Vec<Active>,
}

static ON: AtomicBool = AtomicBool::new(false);
static NEXT: AtomicU64 = AtomicU64::new(0);
static JOURNAL: Mutex<Option<Journal>> = Mutex::new(None);

fn journal() -> MutexGuard<'static, Option<Journal>> {
    JOURNAL.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Journal {
    fn create(dir: &Path) -> io::Result<Journal> {
        std::fs::create_dir_all(dir)?;
        let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let path = dir.join(format!("{}-{since}.{EXTENSION}", std::process::id()));
        let file = OpenOptions::new().read(true).write(true).create_new(true).open(&path)?;
        // Another copy starting now may hold it for a moment, to see whether it was left by a crash.
        if let Err(e) = file.lock() {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        Ok(Journal { file, path, active: Vec::new() })
    }

    /// Writes the innermost activity of each thread. No flush to the disk itself: the system keeps what a
    /// crashed program wrote. The new text covers the old in one write, blank lines over what it leaves, and
    /// only then is the file cut: another thread's plugin may end the program at any point here.
    fn write(&mut self) -> io::Result<()> {
        let mut text = String::new();
        for (i, a) in self.active.iter().enumerate() {
            if self.active.iter().skip(i + 1).any(|later| later.thread == a.thread) {
                continue;
            }
            text.push_str(&format!("{}\t{}\t{}\n", a.note.action.word(), a.note.format, a.note.plugin));
        }
        let len = text.len();
        let old = usize::try_from(self.file.metadata()?.len()).unwrap_or(len);
        text.extend(std::iter::repeat_n('\n', old.saturating_sub(len)));
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(text.as_bytes())?;
        self.file.set_len(len as u64)
    }

    /// Ends the journal and removes its file, emptied first while still locked: a file that can't be removed
    /// then blames nothing.
    fn close(self) {
        let emptied = self.file.set_len(0);
        drop(self.file);
        if let Err(e) = emptied.and(std::fs::remove_file(&self.path)) {
            log::debug!("plugin activity file not removed: {e}");
        }
    }

    fn begin(&mut self, id: u64, note: Note) -> io::Result<()> {
        self.active.push(Active { id, thread: std::thread::current().id(), note });
        self.write()
    }

    fn end(&mut self, id: u64) -> io::Result<()> {
        self.active.retain(|a| a.id != id);
        self.write()
    }
}

/// Keeps one line per note whatever the plugin calls itself.
fn one_line(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).take(MAX_NAME).collect::<String>().trim().to_owned()
}

/// While it lives, the plugin is doing what [`note`] said.
#[must_use = "the note ends when this is dropped"]
pub struct Activity(Option<u64>);

impl Drop for Activity {
    fn drop(&mut self) {
        if let Some(id) = self.0
            && let Some(j) = journal().as_mut()
            && let Err(e) = j.end(id)
        {
            log::debug!("plugin activity not cleared: {e}");
        }
    }
}

/// Notes that `plugin` is about to be asked to do `action`. Costs one flag check when no journal is kept.
pub fn note(format: &str, plugin: &str, action: Action) -> Activity {
    if !ON.load(Ordering::Acquire) {
        return Activity(None);
    }
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let note = Note { plugin: one_line(plugin), format: one_line(format), action };
    match journal().as_mut() {
        Some(j) => {
            if let Err(e) = j.begin(id, note) {
                log::debug!("plugin activity not noted: {e}");
            }
            Activity(Some(id))
        }
        None => Activity(None),
    }
}

/// Starts keeping notes in a new file in `dir`, for this process.
pub fn start(dir: &Path) -> io::Result<()> {
    let new = Journal::create(dir)?;
    finish();
    *journal() = Some(new);
    ON.store(true, Ordering::Release);
    Ok(())
}

/// A normal exit: stops keeping notes and removes this process's file. Does nothing the second time.
pub fn finish() {
    ON.store(false, Ordering::Release);
    let ended = journal().take();
    if let Some(j) = ended {
        j.close();
    }
}

/// What plugins were doing when earlier copies of the app ended without [`finish`]. Each file is read once and
/// removed; the files of copies still running are left alone.
pub fn take_previous(dir: &Path) -> Vec<Note> {
    let mut found: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()) && Path::new(&e.file_name()).extension().is_some_and(|x| x == EXTENSION))
        .map(|e| (e.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH), e.path()))
        .collect();
    found.sort();
    let mut out: Vec<Note> = Vec::new();
    for (modified, path) in found {
        match take_one(&path, modified) {
            Ok(notes) => {
                for n in notes {
                    if !out.contains(&n) {
                        out.push(n);
                    }
                }
            }
            Err(e) => log::debug!("plugin activity file not read: {e}"),
        }
    }
    out
}

fn take_one(path: &Path, modified: SystemTime) -> io::Result<Vec<Note>> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(Vec::new()),
        Err(std::fs::TryLockError::Error(e)) => return Err(e),
    }
    let mut bytes = Vec::new();
    (&mut file).take(MAX_FILE).read_to_end(&mut bytes)?;
    if bytes.is_empty() && modified.elapsed().map_or(true, |age| age < SETTLED) {
        return Ok(Vec::new());
    }
    // Removed while still locked, so no other copy reads it too; emptied when it can't be removed, so it is not
    // told again. What was read is told either way.
    if let Err(e) = std::fs::remove_file(path) {
        log::warn!("plugin activity file not removed: {e}");
        if let Err(e) = file.set_len(0) {
            log::warn!("plugin activity file not emptied: {e}");
        }
    }
    Ok(parse(&String::from_utf8_lossy(&bytes)))
}

/// Reads whole lines only: the file may have been cut off by the crash, or edited.
fn parse(text: &str) -> Vec<Note> {
    let whole = text.rfind('\n').map_or("", |end| &text[..end]);
    whole
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let (word, format, plugin) = (parts.next()?, one_line(parts.next()?), one_line(parts.next()?));
            let action = Action::ALL.into_iter().find(|a| a.word() == word)?;
            (!plugin.is_empty()).then_some(Note { plugin, format, action })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("soundcraft-activity-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn n(plugin: &str, action: Action) -> Note {
        Note { plugin: plugin.into(), format: "VST3".into(), action }
    }

    #[test]
    fn a_copy_that_ended_inside_a_plugin_is_reported_once_and_a_running_one_is_left_alone() {
        let dir = folder("ended");
        let mut running = Journal::create(&dir).unwrap();
        running.begin(0, n("Still Fine", Action::SaveState)).unwrap();
        std::thread::sleep(Duration::from_millis(2));
        let mut crashed = Journal::create(&dir).unwrap();
        crashed.begin(1, n("Outer", Action::SetUp)).unwrap();
        crashed.begin(2, n("Bad Reverb", Action::OpenWindow)).unwrap();
        drop(crashed); // The system closes the file of a process that dies; nothing else runs.

        assert_eq!(take_previous(&dir), [n("Bad Reverb", Action::OpenWindow)], "the innermost call of the thread");
        assert!(take_previous(&dir).is_empty(), "told once");
        assert!(running.path.exists());
        drop(running);
        assert_eq!(take_previous(&dir), [n("Still Fine", Action::SaveState)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_plugin_that_came_back_is_not_blamed() {
        let dir = folder("back");
        let mut j = Journal::create(&dir).unwrap();
        j.begin(1, n("A Much Longer Plugin Name", Action::Load)).unwrap();
        j.begin(2, n("B", Action::Load)).unwrap();
        j.end(1).unwrap();
        assert_eq!(j.active.len(), 1);
        j.end(2).unwrap();
        drop(j);
        assert!(take_previous(&dir).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A file another program holds open without sharing its removal can still be read and written.
    #[cfg(windows)]
    #[test]
    fn a_file_that_cannot_be_removed_is_told_once_and_a_normal_exit_blames_nothing() {
        use std::os::windows::fs::OpenOptionsExt;
        const SHARE_READ_WRITE: u32 = 1 | 2;
        let hold = |path: &Path| OpenOptions::new().read(true).share_mode(SHARE_READ_WRITE).open(path).unwrap();
        let dir = folder("held");
        let mut crashed = Journal::create(&dir).unwrap();
        crashed.begin(1, n("Bad Reverb", Action::Load)).unwrap();
        let path = crashed.path.clone();
        drop(crashed);
        let held = hold(&path);
        assert_eq!(take_previous(&dir), [n("Bad Reverb", Action::Load)]);
        assert!(path.exists() && take_previous(&dir).is_empty(), "told once");
        drop(held);

        let mut quits = Journal::create(&dir).unwrap();
        quits.begin(2, n("Open At Quit", Action::CloseWindow)).unwrap();
        let held = hold(&quits.path);
        quits.close();
        assert!(take_previous(&dir).is_empty());
        drop(held);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn hostile_names_and_damaged_files_never_make_a_false_note() {
        assert_eq!(one_line("Evil\nload\tVST3\tInnocent"), "Evil load VST3 Innocent");
        assert_eq!(parse("load\tVST3\tWhole\nload\tVST3\tCut o"), [n("Whole", Action::Load)]);
        for bad in ["", "\n", "\t\t\n", "load\n", "load\tVST3\n", "explode\tVST3\tX\n", "load\tVST3\t \n", "\u{fffd}\u{0}\n"] {
            assert!(parse(bad).is_empty(), "{bad:?}");
        }
    }

    /// The only test of the process-wide journal, which the others stay away from.
    #[test]
    fn notes_are_kept_only_between_start_and_finish() {
        let dir = folder("process");
        drop(note("VST3", "Early", Action::Load));
        assert!(!dir.exists());
        start(&dir).unwrap();
        let path = journal().as_ref().unwrap().path.clone();
        let busy = note("VST3", "Busy", Action::RestoreState);
        assert!(std::fs::metadata(&path).unwrap().len() > 0, "on disk before the plugin is called");
        drop(busy);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
        let open = note("VST3", "Open At Quit", Action::CloseWindow);
        finish();
        drop(open);
        finish();
        assert!(!path.exists() && take_previous(&dir).is_empty(), "a normal exit blames nothing");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
