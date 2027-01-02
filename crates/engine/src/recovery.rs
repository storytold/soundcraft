//! Autosave and crash recovery for an engine with no window: the desktop app keeps its own
//! [`Autosaver`] and recovery question, `soundcraft-cli mcp` this one. The `session.recovery.*`
//! commands work with both, on the same folders.

use crate::autosave::{self, AGENT_FOLDER, Autosaver, Leftover, PlanKept};
use crate::cmd::{bad, flag_param, str_param};
use crate::file_access::{self, Access};
use crate::model::Session;
use crate::{Engine, EngineError, Result};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// While autosaving fails, it is tried again at most this often: a try may copy a lot of audio.
const RETRY: Duration = Duration::from_secs(2);

/// What autosaves an engine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Keeper {
    /// Nothing (`soundcraft-cli run`).
    #[default]
    Nothing,
    /// [`keep_changes`], after every command.
    Commands,
    /// The desktop window, in [`Recovery::folder`].
    Window,
}

/// Where an engine's unsaved work is kept, and what keeps it.
#[derive(Default)]
pub struct Recovery {
    /// The app's autosave folder, in its settings folder. A session confined to automation roots
    /// uses [`AGENT_FOLDER`] instead: it may touch nothing outside them.
    pub folder: Option<PathBuf>,
    pub keeper: Keeper,
    /// The running autosaver and the folder it writes under.
    saver: Option<(PathBuf, Autosaver)>,
    /// The ones for the folders before it: what they wrote stays until `saver` has written the session too.
    before: Vec<Autosaver>,
    /// The session and revision last looked at.
    seen: Option<(u64, u64)>,
    /// The unsaved changes last handed over, to try again when writing them failed.
    newest: Option<(Arc<Session>, Option<String>)>,
    error: Option<String>,
    tried: Option<Instant>,
    /// The open session is recovered work that hasn't been saved since. Its autosave is the only copy,
    /// so replacing the session keeps it.
    recovered: bool,
}

impl Recovery {
    /// Why the newest changes aren't autosaved.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Note a write that failed in the background. Call it before a command that reports
    /// [`Self::error`].
    pub fn check(&mut self) {
        if let Some(failure) = self.saver.as_ref().and_then(|(_, s)| s.failure()) {
            self.error = Some(failure);
        }
    }

    /// The open session's autosave isn't needed any more.
    fn release(&mut self) {
        if let Some((_, saver)) = &self.saver {
            saver.close(false);
        }
        self.release_before();
        self.newest = None;
        self.error = None;
        self.recovered = false;
    }

    /// The open session is replaced, but its autosave stays for `session.recovery.open`.
    fn leave(&mut self) {
        self.write_last();
        if let Some((_, saver)) = &self.saver {
            saver.close(true);
        }
        if self.error.is_some() {
            // What an earlier folder has is the newest that was written.
            for saver in self.before.drain(..) {
                saver.close(true);
            }
        }
        self.release();
    }

    /// The autosaves in the folders used before aren't needed any more.
    fn release_before(&mut self) {
        for saver in self.before.drain(..) {
            saver.close(false);
        }
    }

    /// Hand over the newest changes.
    fn write(&self) {
        if let (Some((_, saver)), Some((session, origin))) = (&self.saver, &self.newest) {
            saver.write(Arc::clone(session), origin.clone(), None);
        }
    }

    /// Wait for the newest changes to be written.
    fn settle(&mut self) {
        if let Some((_, saver)) = &self.saver
            && let Err(e) = saver.flush()
        {
            self.error = Some(e.to_string());
        }
    }

    /// The newest changes, written before nobody can ask again: tried once more if that fails, or
    /// if they only waited for the next try.
    fn write_last(&mut self) {
        self.check();
        if self.error.is_none() {
            self.settle();
        }
        if self.error.take().is_some() {
            self.write();
            self.settle();
        }
    }

    /// Wait for the newest autosaved changes to be written (retrying once on failure when an
    /// autosaver is running), and return the autosave folder holding them or the error.
    pub fn flush(&mut self) -> std::result::Result<Option<PathBuf>, String> {
        if self.keeper != Keeper::Commands {
            return Ok(None);
        }
        if self.saver.is_some() {
            self.write_last();
        } else {
            self.check();
        }
        if let Some(why) = &self.error {
            return Err(why.clone());
        }
        Ok(self.saver.as_ref().map(|(folder, _)| folder.clone()))
    }
}

impl Drop for Recovery {
    /// Unsaved changes are written, tried once more if that fails, and stay for
    /// `session.recovery.open`.
    fn drop(&mut self) {
        self.write_last();
        if self.error.is_none() {
            self.release_before();
        }
        if let Some((folder, saver)) = self.saver.take() {
            // (waits for the write)
            drop(saver);
            autosave::sweep(&folder);
            autosave::remove_if_unused(&folder);
        }
    }
}

/// The autosave folders in force: with automation roots, one in each write root; otherwise the
/// app's own.
fn folders(e: &Engine) -> Vec<PathBuf> {
    match confined() {
        Some(roots) => roots.write_folders().map(|f| f.join(AGENT_FOLDER)).collect(),
        None => e.recovery.folder.iter().cloned().collect(),
    }
}

fn confined() -> Option<Arc<file_access::AutomationRoots>> {
    file_access::current().filter(|r| !r.is_local())
}

/// Where [`keep_changes`] autosaves: a folder that can be read back is preferred.
fn target_folder(e: &Engine) -> std::result::Result<PathBuf, String> {
    let folders = folders(e);
    let readable = folders.iter().find(|f| confined().is_none_or(|r| r.check(f, Access::Read).is_ok()));
    let folder = readable.or(folders.first()).ok_or("there is no folder to autosave in")?;
    file_access::check_write(folder)?;
    Ok(folder.clone())
}

/// Autosave what changed since the last call, on the autosaver's thread, and what couldn't be
/// written before; drop the autosave of a session that was saved or replaced. Call it after every
/// command, with the roots of that command in force.
pub fn keep_changes(e: &mut Engine) {
    if e.recovery.keeper != Keeper::Commands {
        return;
    }
    e.recovery.check();
    let now = (e.session_serial(), e.revision);
    let due = e.recovery.tried.is_none_or(|t| t.elapsed() >= RETRY);
    if e.recovery.seen == Some(now) && (e.recovery.error.is_none() || !due) {
        return;
    }
    let replaced = e.recovery.seen.is_some_and(|(serial, _)| serial != now.0);
    e.recovery.seen = Some(now);
    let dirty = e.is_dirty();
    if replaced && e.recovery.recovered {
        e.recovery.leave();
    } else if replaced || (!dirty && !e.needs_recovery_copy()) {
        e.recovery.release();
    }
    if !dirty {
        return;
    }
    let failed = e.recovery.error.is_some();
    if failed && !due {
        // Written with the next try, by the autosaver or here, or when the session ends.
        if e.recovery.newest.is_some() {
            let (session, origin) = newest(e);
            if let Some((_, saver)) = &e.recovery.saver {
                saver.write_next(Arc::clone(&session), origin.clone());
            }
            e.recovery.newest = Some((session, origin));
        }
        return;
    }
    e.recovery.tried = Some(Instant::now());
    let folder = match target_folder(e) {
        Ok(folder) => folder,
        Err(why) => {
            e.recovery.error = Some(why);
            return;
        }
    };
    let newest = newest(e);
    let r = &mut e.recovery;
    if r.saver.as_ref().is_some_and(|(at, _)| *at != folder) {
        r.before.extend(r.saver.take().map(|(_, saver)| saver));
    }
    r.newest = Some(newest);
    r.saver.get_or_insert_with(|| (folder.clone(), Autosaver::new(folder)));
    r.write();
    // After a failure, wait: only the write itself tells whether autosaving works again, or
    // whether another folder has the session now.
    if failed || !r.before.is_empty() {
        r.error = None;
        r.settle();
        if r.error.is_none() {
            r.release_before();
        }
    }
}

/// The open session and, absolute, its file: a later run may start in another working directory.
fn newest(e: &Engine) -> (Arc<Session>, Option<String>) {
    let origin = e.path.as_deref().map(|p| std::path::absolute(p).map_or_else(|_| p.to_owned(), |p| p.to_string_lossy().into_owned()));
    (e.session_arc(), origin)
}

/// The unsaved work an engine may open.
#[derive(Default)]
struct Found {
    /// Newest first, and whether its session file is newer.
    work: Vec<(Leftover, bool)>,
    searched: Vec<PathBuf>,
    /// Why a folder couldn't be looked in.
    refused: Option<String>,
}

/// Look for unsaved work. Nothing is deleted.
fn found(e: &Engine) -> Found {
    let mut found = Found::default();
    for folder in folders(e) {
        match autosave::find(&folder) {
            Ok(work) => {
                found.work.extend(work);
                found.searched.push(folder);
            }
            Err(why) => found.refused = Some(why),
        }
    }
    found.work.sort_by_key(|(l, _)| std::cmp::Reverse(l.saved));
    found
}

/// `session.recovery.list`.
pub(crate) fn list(e: &mut Engine) -> Result<Value> {
    e.recovery.settle();
    let Found { work, searched, refused } = found(e);
    let found: Vec<Value> = work
        .iter()
        .map(|(l, outdated)| {
            let saved = l.saved.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            json!({"dir": l.dir.to_string_lossy(), "name": l.name, "session_file": l.origin, "autosaved_unix": saved,
                "unfinished_recording": l.recording, "session_file_newer": outdated})
        })
        .collect();
    let autosaving = match e.recovery.keeper {
        Keeper::Nothing => false,
        Keeper::Commands => target_folder(e).is_ok(),
        Keeper::Window => true,
    };
    let searched: Vec<_> = searched.iter().map(|f| f.to_string_lossy()).collect();
    let mut answer = json!({"searched": searched, "autosaving": autosaving, "found": found});
    if let Some(why) = e.recovery.error() {
        answer["autosave_error"] = json!(why);
    }
    if let Some(why) = refused {
        answer["not_searched"] = json!(why);
    }
    if e.recovery.keeper == Keeper::Window && confined().is_some() {
        answer["note"] = json!("The window's own unsaved work is outside the agent folders: only the person at the window can recover it.");
    }
    Ok(answer)
}

/// The unsaved work a `session.recovery.*` command names with `dir`, as `session.recovery.list` gives
/// it. Opening it is refused while the open session has `unsaved` changes, unless `replace` is true.
pub fn target(e: &Engine, cmd: &str, p: &Value, unsaved: bool) -> Result<Leftover> {
    let dir = str_param(p, "dir").ok_or_else(|| bad(cmd, "`dir` required (session.recovery.list gives it)"))?;
    if cmd == "session.recovery.open" && !flag_param(p, cmd, "replace")? && unsaved {
        return Err(bad(cmd, "the open session has unsaved changes: save it first, or pass `replace: true` to drop them"));
    }
    let Found { work, refused, .. } = found(e);
    // The list gives a name that isn't UTF-8 with replacement characters: two that look alike are not told apart.
    let mut named = work.into_iter().map(|(l, _)| l).filter(|l| l.dir == Path::new(dir) || l.dir.to_string_lossy() == dir);
    let found = named.next().filter(|_| named.next().is_none());
    found.ok_or_else(|| {
        let why = refused.map(|why| format!("; {why}")).unwrap_or_default();
        bad(cmd, format!("no unsaved work at {dir}: pass a `dir` from session.recovery.list (work a running SoundCraft holds isn't listed){why}"))
    })
}

/// `session.recovery.open`. The recovery folder goes only once everything in it was recovered and
/// is autosaved again.
pub(crate) fn open(e: &mut Engine, left: &Leftover) -> Result<Value> {
    let claim = autosave::claim(left)?;
    // A scoped save can leave the document clean with only its autosave
    // confirmed. Switching to another recovery does not confirm that save.
    let keep_current = e.needs_recovery_copy();
    let (missing, kept) = claim.recover(e)?.with_status();
    e.recovery.recovered = keep_current;
    keep_changes(e);
    e.recovery.recovered = e.recovery.keeper == Keeper::Commands;
    e.recovery.settle();
    let safe = e.recovery.keeper == Keeper::Commands && e.recovery.error.is_none();
    let replacement = e.recovery.saver.as_ref().map(|(_, writer)| writer.replacement());
    let removed = safe && kept.is_none() && missing.is_empty() && claim.retire_replaced(e, replacement);
    let mut answer = opened(e, left, &missing, kept, removed);
    if let Some(why) = e.recovery.error() {
        answer["autosave_error"] = json!(why);
    }
    Ok(answer)
}

/// What `session.recovery.open` answers, here and in the window.
pub fn opened(e: &Engine, left: &Leftover, missing: &[String], kept: Option<PlanKept>, removed: bool) -> Value {
    let recording = kept.map(|why| match why {
        PlanKept::Away => "a take is in a Media Folder that isn't connected: connect it, then recover this again",
        PlanKept::NotListed => "a take is in a folder that isn't one of the Media Folders: add it, then recover this again",
        PlanKept::CatalogOff => "a take is in a Media Folder and the Media Catalog is off: turn it on, then recover this again",
        PlanKept::SessionAway => "a take in the session's folder couldn't be read: connect the drive it is on, then recover this again",
        PlanKept::MidiUnread => "recorded MIDI couldn't be read: it stays on disk for a later recovery",
        PlanKept::Unreadable => "the note about a take that was being recorded can't be read: its audio stays where it was recorded",
    });
    json!({"name": e.session().name, "path": e.path, "tracks": e.session().tracks.len(), "missing": missing,
        "recording_not_placed": recording, "dir": left.dir.to_string_lossy(), "removed": removed})
}

/// `session.recovery.discard`.
pub(crate) fn discard(left: &Leftover) -> Result<Value> {
    if !autosave::claim(left)?.discard() {
        return Err(EngineError::Io(format!("could not delete all of {}", left.dir.display())));
    }
    Ok(json!({"removed": left.dir.to_string_lossy()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An edit just after a failed autosave isn't handed over at once. No command follows it, and the
    /// autosaver's own next try writes it.
    #[test]
    fn an_edit_just_after_a_failed_autosave_is_in_its_next_try() {
        let dir = std::env::temp_dir().join(format!("soundcraft-next-try-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.join("Autosave");
        std::fs::write(&root, b"a file where the folder goes").unwrap();
        let mut e = Engine::default();
        e.recovery.folder = Some(root.clone());
        e.recovery.keeper = Keeper::Commands;
        e.recovery.saver = Some((root.clone(), Autosaver::start(root.clone(), Duration::from_secs(10), Duration::from_millis(20))));
        let wait = |e: &Engine, done: &dyn Fn(&Autosaver) -> bool| {
            let began = Instant::now();
            while !done(&e.recovery.saver.as_ref().unwrap().1) {
                assert!(began.elapsed().as_secs() < 30, "never");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        e.execute("track.new", &json!({"name": "First"})).unwrap();
        keep_changes(&mut e);
        wait(&e, &|saver| saver.failure().is_some());
        e.recovery.error = Some("the disk is full".into());
        // (however slow the computer is, the edit comes too soon for a try of its own)
        e.recovery.tried = Some(Instant::now() + Duration::from_secs(60));
        e.execute("track.new", &json!({"name": "Second"})).unwrap();
        keep_changes(&mut e);
        std::fs::remove_file(&root).unwrap();
        wait(&e, &Autosaver::newest_saved);
        // Only the autosaver goes, as in a crash: the engine would write its last changes.
        drop(e.recovery.saver.take());
        let mut again = Engine::default();
        autosave::recover(&mut again, &autosave::leftovers(&root)[0]).unwrap();
        assert!(again.session().track_by_name("Second").is_some());
        drop(e);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
