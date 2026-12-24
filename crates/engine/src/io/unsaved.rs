//! The folders long imports are converted into in a session never saved, marked for
//! [`crate::autosave::remove_unused_imports`] to delete once nothing can need them any more. Its long
//! renders (Consolidate, say) are kept the same way: here they count as imports.
//!
//! Each such import gets a folder of its own under a name never used twice, so nothing else is
//! ever in it (a recording, say) and no later file can be taken for it. The folder holds a mark,
//! which the running SoundCraft keeps locked until it exits: Undo, the clipboard or playback may
//! need the file long after the session last named it. A file something else comes to rely on (a
//! saved session that names it, a link to it) loses its mark, and stays.
//!
//! An unused import isn't removed at once: the mark says how long nothing has needed it, and it
//! goes only after a wait. A SoundCraft from before the marks can't hold them.

use super::OpenFile;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// What the folder of one import is called, before its 32 random hex digits.
const PREFIX: &str = "import";
/// The mark in the folder of an import that may be removed once unused. Whoever takes it away
/// decides: deleted, the import stays for good; renamed to [`GOING`], it is being removed.
pub(crate) const MARK: &str = "unsaved-import";
pub(crate) const GOING: &str = "unsaved-import-removed";

/// The marks this process holds, by path. Never given back while it runs.
static HELD: Mutex<BTreeMap<PathBuf, OpenFile>> = Mutex::new(BTreeMap::new());

fn held() -> MutexGuard<'static, BTreeMap<PathBuf, OpenFile>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether `name` is that of a folder [`new_folder`] makes. No path without one is looked at.
pub(crate) fn is_import_folder(name: &OsStr) -> bool {
    let digits = name.to_str().and_then(|n| n.strip_prefix(PREFIX)?.strip_prefix('-'));
    digits.is_some_and(|d| d.len() == 32 && d.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The folder of the import `file` is in, if it is in one.
fn folder_of(file: &Path) -> Option<&Path> {
    file.parent().filter(|dir| dir.file_name().is_some_and(is_import_folder))
}

fn mark_of(file: &Path) -> Option<PathBuf> {
    Some(std::path::absolute(folder_of(file)?).ok()?.join(MARK))
}

/// A folder in `dir` for one import of a session never saved, marked as one to remove once
/// unused. Where marking fails it has no mark, and so is never removed.
pub(super) fn new_folder(dir: &Path) -> crate::Result<PathBuf> {
    crate::file_access::check_write(dir).map_err(crate::EngineError::Io)?;
    let folder = crate::autosave::create_unique_folder(dir, PREFIX).map_err(|e| crate::EngineError::Io(format!("{}: {e}", dir.display())))?;
    let mark = mark_of(&folder.join(MARK)).unwrap_or_else(|| folder.join(MARK));
    let part = folder.join("part");
    let made = super::create_new_file(&part).and_then(|f| {
        let f = f.ok_or_else(|| crate::EngineError::Io(format!("{} exists", part.display())))?;
        // It gets its name once locked, so no other SoundCraft ever finds it free.
        super::replace_with(&part, &mark, f.try_lock().map_err(std::io::Error::from)).map(|()| f)
    });
    match made {
        Ok(f) => {
            held().insert(mark, f);
        }
        Err(e) => log::warn!("not marked for removal: {e}"),
    }
    Ok(folder)
}

/// Removes `file`, converted for an import that was given up, and the folder it had to itself.
pub(super) fn discard(file: &Path) {
    super::remove_written(file);
    if let Some(folder) = folder_of(file) {
        keep(file);
        super::remove_empty_folder(folder);
    }
}

/// Takes the mark off the import `file` is in, if it has one: it is never removed. False when
/// that couldn't be done, so the file may go away.
pub(super) fn keep(file: &Path) -> bool {
    let Some(mark) = mark_of(file) else { return true };
    let remove = || match super::remove_file(&mark) {
        Ok(()) => {
            // Lasting before anything that names the file is written.
            super::sync_dir(&mark.with_file_name(""));
            true
        }
        // It had none, unless another SoundCraft is just removing the file.
        Err(_) => !super::file_found(&mark) && !super::file_found(mark.with_file_name(GOING)) && super::file_found(file),
    };
    // (removed before its lock is given back)
    let mine = held().remove(&mark);
    // One this SoundCraft made or recovered is its own, wherever a command may write.
    let Some(mine) = mine else { return remove() };
    let kept = crate::file_access::unconfined(remove);
    if !kept && crate::file_access::unconfined(|| super::file_found(&mark)) {
        // Still marked: no other SoundCraft may take it while this one runs.
        held().insert(mark, mine);
    }
    kept
}

/// Holds the mark of the import `file` is in, if it has one, for a session this process recovers.
/// One that can't be held is taken off.
pub(super) fn claim(file: &Path) {
    let Some(mark) = mark_of(file) else { return };
    if held().contains_key(&mark) || !super::file_found(&mark) {
        return;
    }
    match crate::autosave::open_mark(&mark) {
        // (not one taken away since it was opened)
        Ok(f) if f.try_lock().is_ok() && super::file_found(&mark) => {
            let waits_again = crate::autosave::set_unused(&f, None).is_ok();
            held().insert(mark, f);
            // Work an agent recovers inside its folders may be autosaved there next, where no
            // start of the window looks: what it needs stays for good.
            let agent = crate::file_access::current().is_some_and(|roots| !roots.is_local());
            if agent || !waits_again {
                keep(file);
            }
        }
        _ => {
            keep(file);
        }
    }
}

/// Gives back the marks under `dir`, as when this process exits.
#[cfg(test)]
pub(crate) fn release_marks(dir: &Path) {
    held().retain(|mark, _| !mark.starts_with(dir));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;
    use crate::autosave::{Autosaver, discard, leftovers, recover, remove_imports_unused_at};
    use crate::io::{LargeImport, StreamThreshold, decode_import_into, open_session, save_session};
    use craft_audio::{AudioBuffer, EncodeFormat, EncodeOptions};
    use serde_json::json;

    /// Longer than any wait, in seconds.
    const LONG: u64 = 1_000_000_000;
    const DAY: u64 = 24 * 60 * 60;

    /// An autosave folder and a file at another rate, long enough to be converted when imported.
    struct Setup {
        dir: PathBuf,
        root: PathBuf,
        original: String,
        _threshold: StreamThreshold,
    }

    impl Setup {
        fn new(tag: &str) -> Setup {
            let dir = std::env::temp_dir().join(format!("sc-unsaved-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let original = dir.join("Tone.wav");
            let tone = (0..20_000).map(|i| (i as f32 * 0.03).sin() * 0.3).collect();
            let buf = AudioBuffer { sample_rate: 44_100, channels: vec![tone] };
            std::fs::write(&original, craft_audio::encode(&buf, &EncodeOptions::new(EncodeFormat::Wav)).unwrap()).unwrap();
            let original = original.to_string_lossy().into_owned();
            Setup { root: dir.join("Autosave"), original, dir, _threshold: StreamThreshold::set(10_000) }
        }

        /// Imports the file as the window does, and returns the file it was converted into.
        fn import(&self, e: &mut Engine) -> PathBuf {
            let large = LargeImport::for_session(e, Some(&self.root.join("Untitled"))).unwrap();
            let decoded = decode_import_into(&self.original, 48_000, Some(&large)).unwrap();
            e.offer_import(decoded);
            e.execute("file.import_audio", &json!({"path": self.original})).unwrap();
            let id = e.session().sources.last().unwrap().id;
            let played = soundcraft_mix::streamed(e.session().pool.get(id).unwrap()).unwrap();
            assert!(played.path().starts_with(&self.root));
            played.path().to_owned()
        }

        fn autosave(&self, e: &Engine) -> Autosaver {
            let a = Autosaver::new(self.root.clone());
            a.write(e.session_arc(), None, None);
            a.flush().unwrap();
            a
        }

        /// As when this SoundCraft exits, or crashes.
        fn exit(&self) {
            release_marks(&self.dir);
        }

        /// Starts with longer between them than any wait: how many files went at the last.
        fn clean(&self) -> usize {
            self.nearly(0);
            remove_imports_unused_at(&self.root, 3 * LONG)
        }

        /// Starts from `at` on that leave an unused file one more start to go.
        fn nearly(&self, at: u64) {
            for n in 0..3 {
                assert_eq!(remove_imports_unused_at(&self.root, at + n * LONG), 0, "too early, at start {n}");
            }
        }

        fn song(&self) -> String {
            self.dir.join("Song").join("Song.scraft").to_string_lossy().into_owned()
        }
    }

    impl Drop for Setup {
        fn drop(&mut self) {
            self.exit();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn plays(e: &Engine) -> bool {
        let id = e.session().sources[0].id;
        e.session().pool.get(id).is_some_and(|a| soundcraft_mix::whole(a).is_ok_and(|w| w.buffer.frames() > 20_000))
    }

    #[test]
    fn a_converted_import_goes_once_its_session_was_discarded() {
        let s = Setup::new("discarded");
        let mut e = Engine::default();
        let file = s.import(&mut e);
        let beside = s.root.join("Untitled").join("Audio Files").join("Tone.wav");
        std::fs::write(&beside, b"a recording").unwrap();
        std::fs::create_dir(beside.with_file_name("import-Take")).unwrap();
        s.autosave(&e).close(false);
        drop(e);
        s.exit();
        assert_eq!(s.clean(), 1);
        assert!(!file.parent().unwrap().exists());
        assert_eq!(std::fs::read_dir(beside.parent().unwrap()).unwrap().count(), 2, "only what was converted is ever removed");
        assert!(Path::new(&s.original).exists());
    }

    #[test]
    fn a_saved_session_keeps_its_own_copy() {
        let s = Setup::new("saved");
        let mut e = Engine::default();
        let file = s.import(&mut e);
        save_session(&mut e, &s.song()).unwrap();
        drop(e);
        s.exit();
        assert_eq!(s.clean(), 1);
        assert!(!file.exists());
        let mut back = Engine::default();
        assert!(open_session(&mut back, s.song()).unwrap().is_empty());
        assert!(plays(&back));
    }

    /// Another SoundCraft starting looks at the files of this one, also those only Redo still needs.
    #[test]
    fn a_file_a_running_soundcraft_may_need_stays() {
        let s = Setup::new("running");
        let mut e = Engine::default();
        let file = s.import(&mut e);
        assert_eq!(s.clean(), 0);
        assert!(e.undo());
        assert!(e.session().sources.is_empty());
        assert_eq!(s.clean(), 0);
        assert!(e.redo() && plays(&e));
        save_session(&mut e, &s.song()).unwrap();
        assert_eq!(s.clean(), 0, "Undo may still play it");
        assert!(file.exists());
    }

    #[test]
    fn a_file_unsaved_work_needs_stays_until_that_is_discarded() {
        let s = Setup::new("crashed");
        let mut e = Engine::default();
        let file = s.import(&mut e);
        drop((s.autosave(&e), e));
        s.exit();
        assert_eq!(s.clean(), 0);
        let mut back = Engine::default();
        let left = leftovers(&s.root).remove(0);
        assert!(recover(&mut back, &left).unwrap().is_empty());
        discard(&left);
        assert_eq!(s.clean(), 0, "the recovered session plays it");
        assert!(plays(&back));
        drop(back);
        s.exit();
        assert_eq!(s.clean(), 1);
        assert!(!file.exists());
    }

    /// Recovered while another SoundCraft looks at it: neither can hold it for sure, so it stays.
    #[test]
    fn a_file_recovered_while_its_mark_is_held_elsewhere_stays_for_good() {
        let s = Setup::new("contended");
        let mut e = Engine::default();
        let file = s.import(&mut e);
        drop((s.autosave(&e), e));
        s.exit();
        let elsewhere = OpenFile::open(mark_of(&file).unwrap()).unwrap();
        elsewhere.try_lock().unwrap();
        let left = leftovers(&s.root).remove(0);
        recover(&mut Engine::default(), &left).unwrap();
        discard(&left);
        drop(elsewhere);
        s.exit();
        assert_eq!(s.clean(), 0);
        assert!(file.exists());
    }

    /// Its next autosave may be in a folder of the agent's, which the cleanup never looks in.
    #[test]
    fn a_file_an_agent_recovers_in_its_folders_stays_for_good() {
        let s = Setup::new("agent");
        let mut e = Engine::default();
        let file = s.import(&mut e);
        drop((s.autosave(&e), e));
        s.exit();
        let left = leftovers(&s.root).remove(0);
        let roots = crate::file_access::AutomationRoots::new(&[&s.dir], &[&s.dir]).unwrap();
        crate::file_access::confine(roots.as_ref(), || recover(&mut Engine::default(), &left)).unwrap();
        discard(&left);
        s.exit();
        assert_eq!(s.clean(), 0);
        assert!(file.exists());
    }

    #[test]
    fn nothing_goes_while_an_autosave_cannot_be_understood() {
        let s = Setup::new("damaged");
        let mut e = Engine::default();
        let file = s.import(&mut e);
        s.autosave(&e).close(false);
        drop(e);
        s.exit();
        let other = s.root.join("Other 1-1");
        std::fs::create_dir_all(&other).unwrap();
        let needs = format!("{{\"plays\": \"{}\"}}", file.parent().unwrap().file_name().unwrap().to_str().unwrap().to_uppercase());
        for (name, text) in [("session.scraft", "{\"name\": \"cut sho"), ("recording.json", "{"), ("checkpoint", needs.as_str())] {
            std::fs::write(other.join(name), text).unwrap();
            assert_eq!(s.clean(), 0, "{name}");
            std::fs::remove_file(other.join(name)).unwrap();
        }
        assert!(file.exists());
        assert_eq!(s.clean(), 1);
    }

    /// A session names the converted file where it is: a link to it, audio that was missing when
    /// the session was saved, or tracks brought in from an autosave.
    #[test]
    fn a_file_another_session_relies_on_stays_for_good() {
        for how in ["linked", "missing", "tracks", "opened"] {
            let s = Setup::new(how);
            let mut e = Engine::default();
            let file = s.import(&mut e);
            let autosaver = s.autosave(&e);
            let left = std::fs::read_dir(&s.root).unwrap().map(|d| d.unwrap().path().join("session.scraft")).find(|f| f.is_file()).unwrap();
            let left = left.to_string_lossy().into_owned();
            match how {
                "linked" => {
                    e = Engine::default();
                    e.execute("file.import_audio", &json!({"path": file, "link": true})).unwrap();
                }
                "missing" => {
                    e.session_mut().pool = Default::default();
                    e.execute("session.save_copy", &json!({"path": s.song()})).unwrap();
                }
                "tracks" => {
                    e = Engine::default();
                    e.execute("file.import_session_data", &json!({"path": left})).unwrap();
                }
                _ => {
                    e = Engine::default();
                    open_session(&mut e, &left).unwrap();
                }
            }
            autosaver.close(false);
            autosaver.flush().unwrap();
            s.exit();
            assert_eq!(s.clean(), 0, "{how}");
            assert!(file.exists(), "{how}");
            if how == "missing" {
                assert!(open_session(&mut e, s.song()).unwrap().is_empty());
            }
            assert!(plays(&e), "{how}");
        }
    }

    #[test]
    fn a_folder_the_user_put_something_in_stays_whole() {
        let s = Setup::new("shared");
        let file = s.import(&mut Engine::default());
        s.exit();
        let song = file.with_file_name("Song.scraft");
        std::fs::write(&song, b"{}").unwrap();
        assert_eq!(s.clean(), 0);
        assert!(file.exists() && song.exists());
        std::fs::remove_file(&song).unwrap();
        assert_eq!(s.clean(), 1);
    }

    /// A mark that can't be taken off is reported, and what was held stays held.
    #[cfg(unix)]
    #[test]
    fn an_import_that_cannot_be_kept_is_still_held() {
        let s = Setup::new("stuck");
        let mut e = Engine::default();
        let mark = mark_of(&s.import(&mut e)).unwrap();
        e.session_mut().pool = Default::default();
        {
            use std::os::unix::fs::PermissionsExt;
            let folder = mark.parent().unwrap();
            let mode = |m| std::fs::set_permissions(folder, std::fs::Permissions::from_mode(m)).unwrap();
            mode(0o500);
            // (root may write anywhere)
            let refused = std::fs::write(folder.join("x"), b"").is_err();
            let saved = e.execute("session.save_copy", &json!({"path": s.song()})).unwrap();
            mode(0o700);
            let _ = std::fs::remove_file(folder.join("x"));
            if refused {
                assert!(saved["warning"].is_string(), "{saved}");
                assert!(held().contains_key(&mark));
                assert_eq!(s.clean(), 0);
            }
        }
    }

    /// A removal cut short is finished the next time, and nothing comes to rely on the file meanwhile.
    #[test]
    fn a_removal_cut_short_is_finished() {
        let s = Setup::new("cut-short");
        let file = s.import(&mut Engine::default());
        s.exit();
        std::fs::rename(mark_of(&file).unwrap(), file.with_file_name(GOING)).unwrap();
        let mut other = Engine::default();
        assert!(other.execute("file.import_audio", &json!({"path": file, "link": true})).is_err());
        assert_eq!(remove_imports_unused_at(&s.root, 0), 1);
        assert!(!file.parent().unwrap().exists());
    }

    /// A SoundCraft from before the marks holds none, so its Undo is only safe while we wait.
    #[test]
    fn an_unused_file_goes_only_after_a_wait() {
        let s = Setup::new("wait");
        let file = s.import(&mut Engine::default());
        s.exit();
        let start = |now| remove_imports_unused_at(&s.root, now);
        for day in 0..14 {
            assert_eq!(start(LONG + day * DAY), 0, "day {day} is not enough");
        }
        assert_eq!(start(5), 0, "the clock was set back");
        s.nearly(6);
        let mark = mark_of(&file).unwrap();
        let text = std::fs::read_to_string(&mark).unwrap();
        for cut in 0..text.len() {
            std::fs::write(&mark, &text[..cut]).unwrap();
            assert_eq!(start(4 * LONG), 0, "{:?} says nothing", &text[..cut]);
        }
        // The clock was far wrong at one start, and right at those after it.
        for day in 0..8 {
            assert_eq!(start(5 * LONG + day * DAY), 0, "day {day} after the clock was put right");
        }
        assert!(file.exists());
        assert_eq!(start(5 * LONG + 14 * DAY), 1);
    }

    /// However long it had been unused before.
    #[test]
    fn a_file_needed_again_waits_from_the_start() {
        let s = Setup::new("again");
        let mut e = Engine::default();
        let file = s.import(&mut e);
        drop((s.autosave(&e), e));
        s.exit();
        let start = |now| remove_imports_unused_at(&s.root, now);
        let left = leftovers(&s.root).remove(0);
        let aside = s.dir.join("aside");
        let away = || std::fs::rename(&left.dir, &aside).unwrap();
        let back = || std::fs::rename(&aside, &left.dir).unwrap();

        // An autosave named it at a start in between.
        away();
        s.nearly(0);
        back();
        assert_eq!(start(3 * LONG), 0);
        away();
        s.nearly(4 * LONG);
        // What was there at a start in between could not be read.
        let damaged = left.dir.with_extension("scraft");
        std::fs::write(&damaged, "{").unwrap();
        assert_eq!(start(7 * LONG), 0);
        std::fs::remove_file(&damaged).unwrap();
        s.nearly(8 * LONG);
        // It was recovered, and no start saw that.
        back();
        recover(&mut Engine::default(), &left).unwrap();
        discard(&left);
        s.exit();
        s.nearly(11 * LONG);
        assert!(file.exists());
        assert_eq!(start(14 * LONG), 1);
    }

    /// An import given up leaves neither its file nor a mark, and a saved session's own folder
    /// never gets a mark.
    #[test]
    fn only_a_placed_import_of_a_session_never_saved_is_marked() {
        let s = Setup::new("marks");
        let large = LargeImport::for_session(&Engine::default(), Some(&s.root.join("Untitled"))).unwrap();
        drop(decode_import_into(&s.original, 48_000, Some(&large)).unwrap());
        assert_eq!(std::fs::read_dir(&large.dir).unwrap().count(), 0);
        let mut e = Engine::default();
        s.import(&mut e);
        assert_eq!(std::fs::read_dir(&large.dir).unwrap().count(), 1);
        save_session(&mut e, &s.song()).unwrap();
        e.execute("file.import_audio", &json!({"path": s.original})).unwrap();
        let own = std::fs::read_dir(s.dir.join("Song").join("Audio Files")).unwrap().map(|f| f.unwrap().path());
        assert!(own.into_iter().all(|f| f.is_file() && f.extension().is_some_and(|x| x == "wav")));
    }

    /// A session never saved with one track, whose two short clips are consolidated into audio long
    /// enough to go to disk.
    fn consolidated(s: &Setup) -> (Engine, PathBuf) {
        let mut e = Engine { autosave_dir: Some(s.root.clone()), ..Engine::default() };
        let doc = e.session_mut();
        let tone = (0..4_000).map(|i| (i as f32 * 0.03).sin() * 1.5).collect();
        let src =
            crate::io::add_source(doc, "Vox", AudioBuffer { sample_rate: 48_000, channels: vec![tone] }, None, soundcraft_model::FileFormat::Wav);
        let t = doc.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, Some("Vox"));
        for at in [0, 20_000] {
            let id = doc.new_clip_id();
            crate::edit::place_clip(doc, t, soundcraft_model::Clip::audio(id, "Vox", src, 0, at, 4_000));
        }
        let before = sound(&e);
        e.execute("edit.consolidate", &json!({"tracks": [t.0], "start": 0, "end": 24_000})).unwrap();
        let id = e.session().sources.last().unwrap().id;
        let file = soundcraft_mix::streamed(e.session().pool.get(id).unwrap()).expect("plays from disk").path().to_owned();
        assert!(file.starts_with(&s.root) && folder_of(&file).is_some(), "{}", file.display());
        assert!(sound(&e) == before, "it sounds different");
        (e, file)
    }

    fn sound(e: &Engine) -> Vec<Vec<f32>> {
        soundcraft_mix::render_clips(e.session(), e.session().tracks[0].id, soundcraft_time::Range::new(0, 30_000))
    }

    #[test]
    fn a_long_render_of_a_discarded_session_goes() {
        let s = Setup::new("render-discarded");
        let (mut e, file) = consolidated(&s);
        assert!(e.undo());
        assert_eq!(s.clean(), 0, "Redo still needs it");
        assert!(e.redo());
        s.autosave(&e).close(false);
        drop(e);
        s.exit();
        assert_eq!(s.clean(), 1);
        assert!(!file.parent().unwrap().exists());
    }

    #[test]
    fn a_saved_session_keeps_its_long_render() {
        let s = Setup::new("render-saved");
        let (mut e, file) = consolidated(&s);
        let before = sound(&e);
        save_session(&mut e, &s.song()).unwrap();
        assert!(sound(&e) == before && e.undo() && e.redo() && sound(&e) == before);
        save_session(&mut e, &s.song()).unwrap();
        drop(e);
        s.exit();
        assert_eq!(s.clean(), 1);
        assert!(!file.exists());
        let mut back = Engine::default();
        assert!(open_session(&mut back, s.song()).unwrap().is_empty());
        assert!(sound(&back) == before);
    }

    #[test]
    fn a_long_render_comes_back_after_a_crash() {
        let s = Setup::new("render-crashed");
        let (e, file) = consolidated(&s);
        let before = sound(&e);
        drop((s.autosave(&e), e));
        s.exit();
        assert_eq!(s.clean(), 0);
        let left = leftovers(&s.root).remove(0);
        let mut back = Engine::default();
        assert!(recover(&mut back, &left).unwrap().is_empty());
        discard(&left);
        assert_eq!(s.clean(), 0, "the recovered session plays it");
        assert!(sound(&back) == before);
        save_session(&mut back, &s.song()).unwrap();
        drop(back);
        s.exit();
        assert_eq!(s.clean(), 1);
        assert!(!file.exists());
        let mut again = Engine::default();
        assert!(open_session(&mut again, s.song()).unwrap().is_empty() && sound(&again) == before);
    }

    /// Nothing plays what a command rendered before it failed.
    #[test]
    fn a_failed_long_render_leaves_no_folder() {
        let s = Setup::new("render-failed");
        let (mut e, file) = consolidated(&s);
        let doc = e.session_mut();
        let long = doc.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, Some("Too long"));
        let id = doc.new_clip_id();
        let clip = soundcraft_model::Clip::audio(id, "Too long", doc.sources[0].id, 0, i64::MAX / 4, 4_000);
        doc.track_mut(long).unwrap().playlist_mut().unwrap().clips.push(clip);
        let tracks = [e.session().tracks[0].id.0, long.0];
        assert!(e.execute("track.commit", &json!({"tracks": tracks})).is_err());
        let folder = file.parent().unwrap().parent().unwrap();
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1, "only the first render is left");
        assert!(file.exists());
    }

    /// A file name the disk refuses: the folder made for the file goes again, also when the track's
    /// name reads as a path, and the render is kept in memory.
    #[test]
    fn a_long_render_whose_file_cant_be_made_leaves_no_folder() {
        let s = Setup::new("render-name");
        let (mut e, file) = consolidated(&s);
        let folder = file.parent().unwrap().parent().unwrap().to_owned();
        // (names are cut to a number of characters, and these take three bytes each)
        let name = format!("Lead/{}", "\u{97f3}".repeat(120));
        let t = e.session().tracks[0].id;
        e.session_mut().track_mut(t).unwrap().name = name;
        e.execute("edit.consolidate", &json!({"tracks": [t.0], "start": 0, "end": 24_000})).unwrap();
        let id = e.session().sources.last().unwrap().id;
        let streamed = soundcraft_mix::streamed(e.session().pool.get(id).unwrap()).is_some();
        // (elsewhere the limit is in characters, and the file is made)
        assert!(!streamed || !cfg!(target_os = "linux"));
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), if streamed { 2 } else { 1 });
    }

    /// An agent that may not write to the autosave folder still gets its render, in memory.
    #[test]
    fn a_long_render_outside_an_agents_folders_stays_in_memory() {
        let s = Setup::new("render-agent");
        let (mut e, file) = consolidated(&s);
        let folder = file.parent().unwrap().parent().unwrap().to_owned();
        let own = s.dir.join("agent");
        std::fs::create_dir_all(&own).unwrap();
        let roots = crate::file_access::AutomationRoots::new(&[&own], &[&own]).unwrap();
        let t = e.session().tracks[0].id.0;
        crate::file_access::confine(roots.as_ref(), || e.execute("track.commit", &json!({"tracks": [t]}))).unwrap();
        let id = e.session().sources.last().unwrap().id;
        assert!(soundcraft_mix::streamed(e.session().pool.get(id).unwrap()).is_none());
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1);
    }
}
