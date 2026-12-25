//! What hosted plugins are being asked to do right now, kept in a small file, so that when one takes
//! the program down with it, the next launch can name it.
//!
//! The plugin hosts call [`note`] just before they enter a plugin's code and drop the returned guard when
//! it comes back. Nothing is written until the desktop app calls [`start`]; helper processes and
//! command-line tools never do. Each running copy of the app holds a lock on its own file, which the
//! system releases however that copy ends, so [`take_previous`] tells a crashed copy from one that is
//! still running.
//!
//! Only names are kept, no paths. Never call [`note`] on the audio thread, it writes to disk; a plugin that
//! crashes while it processes audio is therefore not named here. What is kept then is only that audio ran
//! through installed plugins, and the session's name ([`set_playing`]).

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
    /// Something it asked the host to call it for, on the main thread.
    Callback,
}

impl Action {
    const ALL: [Action; 7] =
        [Action::Load, Action::SetUp, Action::RestoreState, Action::SaveState, Action::OpenWindow, Action::CloseWindow, Action::Callback];

    /// Whether opening and saving a session asks the plugin for this again without anyone choosing to. A
    /// plugin's window opens only when somebody opens it.
    fn comes_with_the_session(self) -> bool {
        !matches!(self, Action::OpenWindow | Action::CloseWindow)
    }

    fn word(self) -> &'static str {
        match self {
            Action::Load => "load",
            Action::SetUp => "set_up",
            Action::RestoreState => "restore_state",
            Action::SaveState => "save_state",
            Action::OpenWindow => "open_window",
            Action::CloseWindow => "close_window",
            Action::Callback => "callback",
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

impl Note {
    fn is(&self, format: &str, plugin: &str) -> bool {
        self.format == format && self.plugin == one_line(plugin)
    }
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
    /// The plugins this process keeps switched off. If it crashes too, the next one must hold them as well: with
    /// two bad plugins in a session, each launch would else hold one and end inside the other.
    held: Vec<Note>,
    /// See [`set_playing`].
    playing: Option<String>,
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
        Ok(Journal { file, path, active: Vec::new(), held: Vec::new(), playing: None })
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
        for n in &self.held {
            text.push_str(&format!("{HELD_MARK}{}\t{}\t{}\n", n.action.word(), n.format, n.plugin));
        }
        if let Some(session) = &self.playing {
            text.push_str(&format!("{PLAYING_MARK}{session}\n"));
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

/// Starts the line that says audio was running through installed plugins, before the session's name.
const PLAYING_MARK: &str = "playing\t";

/// Puts on record that audio runs through installed plugins of the session of this name, or with `None` that it
/// no longer does. Say it before the audio starts and take it back after it stopped, never on the audio thread.
/// Writes only when that changes.
pub fn set_playing(session: Option<&str>) {
    if !ON.load(Ordering::Acquire) {
        return;
    }
    let session = session.map(one_line);
    if let Some(j) = journal().as_mut()
        && j.playing != session
    {
        j.playing = session;
        if let Err(e) = j.write() {
            log::debug!("playback not noted: {e}");
        }
    }
}

/// Starts the line of a plugin that was held, before what it was doing at the crash it is held for.
const HELD_MARK: &str = "held:";

/// The plugins this process doesn't load, with what they were doing at the crash.
static HELD: Mutex<Vec<Note>> = Mutex::new(Vec::new());
/// Set while every installed plugin is kept switched off ([`hold_all`]): those let go again one by one, as
/// (format, name).
static ALL_BUT: Mutex<Option<Vec<(String, String)>>> = Mutex::new(None);
static RELEASES: AtomicU64 = AtomicU64::new(0);

fn held() -> MutexGuard<'static, Vec<Note>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

fn all_but() -> MutexGuard<'static, Option<Vec<(String, String)>>> {
    ALL_BUT.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why a host doesn't load a plugin that is kept switched off.
pub fn held_reason() -> &'static str {
    if all_held() {
        "it is switched off because SoundCraft closed unexpectedly during playback"
    } else {
        "it is switched off because SoundCraft closed unexpectedly while using it"
    }
}

/// Keeps every installed plugin switched off in this process, until [`release`] lets one go or [`release_all`]
/// all of them: after a crash during playback nobody knows which one it was.
pub fn hold_all() {
    all_but().get_or_insert_default();
}

/// Whether [`hold_all`] is in force.
pub fn all_held() -> bool {
    all_but().is_some()
}

/// Ends [`hold_all`] alone: a plugin held by its name ([`hold`]) stays switched off. `false` when it wasn't in force.
pub fn end_hold_all() -> bool {
    let ended = all_but().take().is_some();
    if ended {
        RELEASES.fetch_add(1, Ordering::Release);
    }
    ended
}

/// Lets the hosts load every plugin again. `false` when none was held.
pub fn release_all() -> bool {
    let all = all_but().take().is_some();
    let some = !std::mem::take(&mut *held()).is_empty();
    if some {
        note_held();
    }
    if all || some {
        RELEASES.fetch_add(1, Ordering::Release);
    }
    all || some
}

/// Keeps the plugins of `notes` (from [`take_previous`]) switched off in this process, so that opening the
/// session again doesn't end it again: the hosts refuse to load them until [`release`]. One that ended the
/// program only with its window is left on. Plugins that share a name and format are held together.
pub fn hold(notes: &[Note]) {
    {
        let mut held = held();
        for n in notes.iter().filter(|n| n.action.comes_with_the_session()) {
            if !held.iter().any(|h| h.is(&n.format, &n.plugin)) {
                held.push(n.clone());
            }
        }
    }
    note_held();
}

/// Whether this plugin is kept switched off.
pub fn is_held(format: &str, plugin: &str) -> bool {
    held().iter().any(|h| h.is(format, plugin)) || held_with_all(format, &one_line(plugin))
}

/// Whether [`hold_all`] keeps the plugin of this name (as [`one_line`] gives it) switched off.
fn held_with_all(format: &str, name: &str) -> bool {
    all_but().as_ref().is_some_and(|on| !on.iter().any(|(f, n)| f == format && n == name))
}

/// Whether any plugin of this format may be kept switched off.
pub fn any_held(format: &str) -> bool {
    all_held() || held().iter().any(|h| h.format == format)
}

/// Lets the hosts load the plugin again. `false` when it wasn't held.
pub fn release(format: &str, plugin: &str) -> bool {
    let noted = {
        let mut held = held();
        let before = held.len();
        held.retain(|h| !h.is(format, plugin));
        held.len() != before
    };
    if noted {
        note_held();
    }
    let name = one_line(plugin);
    let with_all = held_with_all(format, &name);
    if with_all && let Some(on) = all_but().as_mut() {
        on.push((format.to_owned(), name));
    }
    let released = noted || with_all;
    if released {
        RELEASES.fetch_add(1, Ordering::Release);
    }
    released
}

/// Puts the held plugins on record, if a journal is kept.
fn note_held() {
    if let Some(j) = journal().as_mut() {
        j.held.clone_from(&held());
        if let Err(e) = j.write() {
            log::debug!("held plugins not noted: {e}");
        }
    }
}

/// Grows with each [`release`], for whoever remembers that a plugin couldn't be made.
pub fn releases() -> u64 {
    RELEASES.load(Ordering::Acquire)
}

/// Starts keeping notes in a new file in `dir`, for this process.
pub fn start(dir: &Path) -> io::Result<()> {
    let new = Journal::create(dir)?;
    finish();
    *journal() = Some(new);
    note_held();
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

/// How earlier copies of the app ended without [`finish`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Previous {
    /// What plugins were doing.
    pub notes: Vec<Note>,
    /// The session that was playing through installed plugins ([`set_playing`]), if one was. Force-closing the app
    /// and a power cut leave this too.
    pub playing: Option<String>,
}

/// What plugins were doing when earlier copies of the app ended without [`finish`]. Each file is read once and
/// removed; the files of copies still running are left alone.
pub fn take_previous(dir: &Path) -> Previous {
    let mut found: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()) && Path::new(&e.file_name()).extension().is_some_and(|x| x == EXTENSION))
        .map(|e| (e.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH), e.path()))
        .collect();
    found.sort();
    let mut out = Previous::default();
    for (modified, path) in found {
        match take_one(&path, modified) {
            Ok(one) => {
                for n in one.notes {
                    if !out.notes.contains(&n) {
                        out.notes.push(n);
                    }
                }
                out.playing = one.playing.or(out.playing);
            }
            Err(e) => log::debug!("plugin activity file not read: {e}"),
        }
    }
    out
}

fn take_one(path: &Path, modified: SystemTime) -> io::Result<Previous> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(Previous::default()),
        Err(std::fs::TryLockError::Error(e)) => return Err(e),
    }
    let mut bytes = Vec::new();
    (&mut file).take(MAX_FILE).read_to_end(&mut bytes)?;
    if bytes.is_empty() && modified.elapsed().map_or(true, |age| age < SETTLED) {
        return Ok(Previous::default());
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

/// Reads whole lines only: the file may have been cut off by the crash, or edited. The plugins that were held
/// count only when the process ended inside another one; after any other end they get their next try.
fn parse(text: &str) -> Previous {
    let whole = text.rfind('\n').map_or("", |end| &text[..end]);
    let (mut notes, mut held, mut playing) = (Vec::new(), Vec::new(), None);
    for line in whole.lines() {
        if let Some(session) = line.strip_prefix(PLAYING_MARK) {
            playing = Some(one_line(session));
            continue;
        }
        let (line, list) = line.strip_prefix(HELD_MARK).map_or((line, &mut notes), |rest| (rest, &mut held));
        list.extend(parse_line(line));
    }
    if !notes.is_empty() {
        notes.append(&mut held);
    }
    Previous { notes, playing }
}

fn parse_line(line: &str) -> Option<Note> {
    let mut parts = line.splitn(3, '\t');
    let (word, format, plugin) = (parts.next()?, one_line(parts.next()?), one_line(parts.next()?));
    let action = Action::ALL.into_iter().find(|a| a.word() == word)?;
    (!plugin.is_empty()).then_some(Note { plugin, format, action })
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

        assert_eq!(take_previous(&dir).notes, [n("Bad Reverb", Action::OpenWindow)], "the innermost call of the thread");
        assert!(take_previous(&dir).notes.is_empty(), "told once");
        assert!(running.path.exists());
        drop(running);
        assert_eq!(take_previous(&dir).notes, [n("Still Fine", Action::SaveState)]);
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
        assert!(take_previous(&dir).notes.is_empty());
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
        assert_eq!(take_previous(&dir).notes, [n("Bad Reverb", Action::Load)]);
        assert!(path.exists() && take_previous(&dir).notes.is_empty(), "told once");
        drop(held);

        let mut quits = Journal::create(&dir).unwrap();
        quits.begin(2, n("Open At Quit", Action::CloseWindow)).unwrap();
        let held = hold(&quits.path);
        quits.close();
        assert!(take_previous(&dir).notes.is_empty());
        drop(held);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn hostile_names_and_damaged_files_never_make_a_false_note() {
        assert_eq!(one_line("Evil\nload\tVST3\tInnocent"), "Evil load VST3 Innocent");
        assert_eq!(parse("load\tVST3\tWhole\nload\tVST3\tCut o").notes, [n("Whole", Action::Load)]);
        for bad in ["", "\n", "\t\t\n", "load\n", "load\tVST3\n", "explode\tVST3\tX\n", "load\tVST3\t \n", "\u{fffd}\u{0}\n"] {
            assert!(parse(bad).notes.is_empty(), "{bad:?}");
        }
    }

    #[test]
    fn two_plugins_that_crash_in_turn_are_both_held_in_the_end() {
        let dir = folder("two");
        let mut second = Journal::create(&dir).unwrap();
        second.held = vec![n("Bad Reverb", Action::RestoreState)];
        second.begin(1, n("Bad Delay", Action::Load)).unwrap();
        drop(second);
        assert_eq!(take_previous(&dir).notes, [n("Bad Delay", Action::Load), n("Bad Reverb", Action::RestoreState)]);

        let mut other_end = Journal::create(&dir).unwrap();
        other_end.held = vec![n("Bad Reverb", Action::RestoreState)];
        other_end.begin(1, n("Fine", Action::Load)).unwrap();
        other_end.end(1).unwrap();
        drop(other_end);
        assert!(take_previous(&dir).notes.is_empty(), "a power cut later on blames nobody");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_copy_that_ended_during_playback_names_the_session_only_while_it_played() {
        let dir = folder("playing");
        let mut j = Journal::create(&dir).unwrap();
        j.playing = Some(one_line("Night\nload\tVST3\tInnocent"));
        j.write().unwrap();
        drop(j);
        let playing = Some("Night load VST3 Innocent".to_owned());
        assert_eq!(take_previous(&dir), Previous { notes: vec![], playing });
        assert_eq!(take_previous(&dir), Previous::default(), "told once");

        let mut stopped = Journal::create(&dir).unwrap();
        stopped.playing = Some("Night".into());
        stopped.write().unwrap();
        stopped.playing = None;
        stopped.begin(1, n("Bad Reverb", Action::SaveState)).unwrap();
        drop(stopped);
        assert_eq!(take_previous(&dir), Previous { notes: vec![n("Bad Reverb", Action::SaveState)], playing: None });
        assert_eq!(parse("playing\t\n").playing.as_deref(), Some(""), "a session without a name");
        assert_eq!(parse("playing\tCut o").playing, None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn with_every_plugin_held_each_can_be_let_go_alone() {
        let _turn = PROCESS.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(!release_all());
        hold_all();
        assert!(any_held("CLAP") && is_held("CLAP", "Any") && is_held("VST3", "Any"));
        let before = releases();
        assert!(release("CLAP", "Any") && !release("CLAP", "Any"));
        assert!(!is_held("CLAP", "Any") && is_held("VST3", "Any") && all_held());
        hold_all();
        assert!(!is_held("CLAP", "Any"), "asked again, it keeps what was let go");
        assert!(release_all() && !is_held("VST3", "Any") && !any_held("CLAP"));
        assert!(releases() >= before + 2);
    }

    /// The tests of the process-wide journal and list take turns.
    static PROCESS: Mutex<()> = Mutex::new(());

    #[test]
    fn a_plugin_that_would_crash_with_the_session_is_held_until_it_is_released() {
        let _turn = PROCESS.lock().unwrap_or_else(PoisonError::into_inner);
        let long = "Held Reverb ".repeat(40);
        let noted = |action| Note { plugin: one_line(&long), ..n("", action) };
        hold(&[noted(Action::RestoreState), noted(Action::SetUp), n("Held Window", Action::OpenWindow)]);
        assert!(is_held("VST3", &long), "by the name the plugin gives, which the note may have cut");
        assert!(!is_held("CLAP", &long), "the same plugin in another format is another file");
        assert!(!is_held("VST3", "Held Window"), "it loads and plays; only its window is trouble");
        let before = releases();
        assert!(release("VST3", &long) && !is_held("VST3", &long));
        assert!(releases() > before);
        assert!(!release("VST3", &long));
    }

    /// The only test that starts the process-wide journal.
    #[test]
    fn notes_are_kept_only_between_start_and_finish() {
        let _turn = PROCESS.lock().unwrap_or_else(PoisonError::into_inner);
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
        assert!(!path.exists() && take_previous(&dir).notes.is_empty(), "a normal exit blames nothing");

        // Playback is on record between its start and its end, and not after a normal exit during it.
        start(&dir).unwrap();
        let path = journal().as_ref().unwrap().path.clone();
        set_playing(Some("Night Drive"));
        assert!(std::fs::metadata(&path).unwrap().len() > 0);
        set_playing(None);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
        set_playing(Some("Night Drive"));
        finish();
        assert_eq!(take_previous(&dir), Previous::default());

        // Held before or after the journal starts, a plugin is on record until it is let go.
        hold(&[n("Held Early", Action::Load)]);
        start(&dir).unwrap();
        hold(&[n("Held Late", Action::Load)]);
        let path = journal().as_ref().unwrap().path.clone();
        // Through the journal's own handle: on Windows its lock keeps every other one from reading.
        let mut text = String::new();
        if let Some(j) = journal().as_mut() {
            j.file.seek(SeekFrom::Start(0)).unwrap();
            j.file.read_to_string(&mut text).unwrap();
        }
        assert!(text.contains("Held Early") && text.contains("Held Late"), "{text}");
        assert!(release("VST3", "Held Early") && release("VST3", "Held Late"));
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
        finish();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
