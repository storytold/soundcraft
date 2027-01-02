use super::bundle::save_session_bundle;
#[cfg(test)]
use super::import::add_source;
use super::import::{DecodedAudioUse, MAX_IMPORT_SAMPLES, at_rate, decode_whole, limit_within, relink_videos_saved_to, room_beside_disk};
use super::open::{LoadedSession, OpenProgress, weight};
use super::overviews::Overviews;
use super::{
    Arc, Engine, EngineError, LeftOut, NewFile, NewFiles, OsStr, Path, PathBuf, Result, Session, Source, SourceAudio, file_key, read_file,
    read_session_text, stored_path, write_session, write_session_at,
};
use crate::SrcQuality;

/// Save the session to `path` (a `.scraft` file). Audio that only exists in memory is written
/// as 32-bit float WAV into `Audio Files/` next to it. Returns how many audio files were written.
///
/// In the browser there are no folders: the session and all its audio go out as one bundle file
/// (`<name>.scraftz`, see [`session_bundle`]) through the host's delivery hook ([`set_deliver`]).
pub fn save_session(e: &mut Engine, path: &str) -> Result<usize> {
    save_session_warned(e, path).map(|(written, _)| written)
}

/// [`save_session`], with what it could not do, all of it: the engine's messages keep the newest only.
pub(crate) fn save_session_warned(e: &mut Engine, path: &str) -> Result<(usize, Vec<String>)> {
    if cfg!(target_arch = "wasm32") {
        return save_session_bundle(e, path).map(|written| (written, Vec::new()));
    }
    save_with_confirmation(e, path, super::confirm_directory)
}

fn save_with_confirmation(e: &mut Engine, path: &str, sync: super::ConfirmDirectory) -> Result<(usize, Vec<String>)> {
    let file = super::session_file(path);
    let scoped = crate::file_access::current().is_some();
    let mut warning = None;
    let mut pending = Vec::new();
    let mut notes = None;
    if let Some(recovered) = &e.recovered {
        crate::file_access::check_write(&file).map_err(EngineError::Io)?;
        let (base, missing) = super::project_base(&file)?;
        match recovered.pending_parents(&base, &missing) {
            Ok(parents) => pending = parents,
            // A full or missing autosave disk mustn't prevent saving elsewhere.
            // Only an unrestricted save can confirm the new folders itself.
            Err(err) if !scoped => {
                log::warn!("saving recovered work without a note in its autosave: {err}");
                warning = Some(format!("Could not update the recovery folder. Save again when it is available. {err}"));
                super::check_active_backup(&file)?;
            }
            Err(err) => return Err(err),
        }
        if !scoped {
            notes = Some(crate::autosave::DestinationNotes::prepare(&base, &missing, warning.is_some(), &mut pending, sync)?);
        }
    }
    // Every save must protect recovered streams, even when the caller
    // lacks permission to confirm publication and retire the checkpoint.
    let protect_streams = e.protect_recovered_streams || e.recovered.is_some();
    let may_retire = e.recovered.is_some() && !scoped;
    separate_clashing_files(e, &file);
    let gone = gone_files(e, &file);
    let (mut given, mut left_out) = (NewFiles::new(), LeftOut::default());
    let mut published = None;
    let saved = write_session(e.session(), path, false, &mut given, Some(&mut left_out), may_retire.then_some(sync), Some(&mut published));
    let retry = |e: &mut Engine| {
        write_again_where_taken(e, &file, &given);
        write_again_if_gone(e);
    };
    let (mut fresh, written, p, fingerprint) = saved.inspect_err(|_| {
        if let Some(fp) = published {
            record_published(e, &file, fp);
        }
        retry(e);
    })?;
    record_published(e, &file, fingerprint);
    if may_retire {
        pending.iter().map(PathBuf::as_path).try_for_each(sync).inspect_err(|_| retry(e))?;
        if let Some(notes) = notes {
            notes.confirmed();
        }
    }
    write_again_after_undo(e, &fresh, &p, &gone);
    // A source saved as a link to its unreadable original stays an import here, so the next save
    // tries to copy it again.
    for (i, _) in &left_out.links {
        if let (Some(now), Some(was)) = (fresh.sources.get_mut(*i), e.session().sources.get(*i)) {
            now.clone_from(was);
        }
    }
    let overviews = Overviews::of_session(&p, e);
    let (moved, stuck) = rebind_streams(&mut fresh, &p, e.src_quality(), &left_out.links, overviews.as_ref(), protect_streams);
    // The old streams can still depend on the only good copies in the
    // recovery folder. Keep the document and its paths intact for a retry.
    if protect_streams && !stuck.is_empty() {
        retry(e);
        return Err(EngineError::Io(stuck.join("\n")));
    }
    let held = e.clipboard.held_sources(e.session());
    let links: std::collections::HashSet<_> = e.session().sources.iter().filter(|src| linked(src)).map(|src| src.id).collect();
    // Keep the in-memory document in sync (paths, unsaved flags) without an undo step.
    let before = std::mem::replace(e.session_mut(), fresh);
    // The streams are bound already: a held take that plays from its file follows to the new one.
    let mut takes = std::mem::take(&mut e.locked_takes);
    takes.follow_save(&before, e.session());
    e.locked_takes = takes;
    // Undo and Redo hold the session as it was: they play the copies too, not files that may go away.
    let copy_of = |s: &Session, src: &Source| {
        let audio = s.pool.get(src.id)?;
        moved.iter().find(|(old, _)| Arc::ptr_eq(old, audio)).map(|(_, new)| (src.id, Arc::clone(new)))
    };
    e.update_media(
        |s| s.sources.iter().any(|src| copy_of(s, src).is_some()),
        |s| {
            let copies: Vec<_> = s.sources.iter().filter_map(|src| copy_of(s, src)).collect();
            copies.into_iter().for_each(|(id, audio)| s.pool.insert(id, audio));
        },
    );
    keep_copies_after_undo(e, &links, &p);
    // The session now holds new audio handles for what it played from the old files; the copied
    // sources it held keep being held, so a paste in this session doesn't add them a second time.
    let mut clipboard = std::mem::take(&mut e.clipboard);
    clipboard.rehold(e.session(), &held);
    e.clipboard = clipboard;
    e.path = Some(p.to_string_lossy().into_owned());
    e.file_seen = Some(fingerprint);
    if left_out.links.is_empty() {
        e.mark_clean();
        if !scoped {
            e.protect_recovered_streams = false;
        }
        // Saving a recovered document as a copy also completes recovery. A
        // partial save, a background copy or a scoped agent must not retire it.
        if may_retire
            && warning.is_none()
            && let Some(recovered) = e.recovered.as_ref()
            && recovered.saved(&p, e.session())
        {
            e.recovered = None;
        }
    } else {
        // With audio left out the session still has unsaved work, and keeps its autosave. What was
        // saved names the links, and plays the copies made: no other original stays open for it.
        let mut saved = e.session().clone();
        for (i, link) in left_out.links {
            if let Some(src) = saved.sources.get_mut(i) {
                *src = link;
            }
        }
        e.saved = Arc::new(saved);
        e.recovered_over = None;
        e.file_replaced = false;
        // The file holds this document's tracks now, as after any save.
        e.id_floor = u64::MAX;
    }
    let why: Vec<String> = left_out.why.into_iter().chain(stuck).chain(warning).collect();
    why.iter().for_each(|w| e.message(w.clone()));
    Ok((written, why))
}

fn record_published(e: &mut Engine, file: &Path, fingerprint: blake3::Hash) {
    if e.path.as_deref().is_some_and(|own| super::same_path(Path::new(own), file)) {
        e.file_seen = Some(fingerprint);
    }
}

/// A link in `links` that the save just made copied is that copy in the sessions Undo and Redo bring back too: the
/// session file `file` can't open the link, and its file may be gone by then. In a session of
/// another folder the copy's path could lead to other audio, so there it has its full path.
fn keep_copies_after_undo(e: &mut Engine, links: &std::collections::HashSet<soundcraft_model::SourceId>, file: &Path) {
    let now = e.session_arc();
    let copied: Vec<_> = now.sources.iter().filter(|src| links.contains(&src.id) && !linked(src)).collect();
    if copied.is_empty() {
        return;
    }
    for doc in e.past_sessions() {
        for &src in &copied {
            if !doc.sources.iter().any(|old| old.id == src.id && linked(old)) {
                continue;
            }
            let mut copy = src.clone();
            if !beside(doc, file) {
                // Its full path, as a take has until it is saved. One that isn't text can't be stored.
                let full = file.parent().and_then(|dir| std::path::absolute(dir.join(&src.path)).ok()?.into_os_string().into_string().ok());
                copy.unsaved = full.is_none();
                copy.path = full.unwrap_or(copy.path);
            }
            let doc = Arc::make_mut(doc);
            for old in doc.sources.iter_mut().filter(|old| old.id == src.id) {
                *old = Source { name: old.name.clone(), ..copy.clone() };
            }
            if let Some(audio) = now.pool.get(src.id) {
                doc.pool.insert(src.id, Arc::clone(audio));
            }
        }
    }
}

/// The path from the session's folder `dir` of the saved file `src` has in there, if it has one. A
/// take names its file by its full path until the next save.
pub(super) fn saved_here(src: &Source, dir: &Path) -> Option<String> {
    if src.unsaved || linked(src) {
        return None;
    }
    let path = Path::new(&src.path);
    let path = if path.is_absolute() { path.strip_prefix(dir).ok()? } else { path };
    let parts: Option<Vec<_>> = path.iter().map(OsStr::to_str).collect();
    parts.filter(|_| path.is_relative()).map(|parts| parts.join("/"))
}

/// [`saved_here`] for the sources of `doc` in the folder of the session file `file`. A session of another folder has a
/// file in there only by its full path: the copy of a link that a save made ([`keep_copies_after_undo`]).
fn saved_beside(doc: &Session, file: &Path) -> impl Fn(&Source) -> Option<String> + use<> {
    let here = beside(doc, file);
    let dir = file.parent().and_then(|dir| if here { Some(dir.to_path_buf()) } else { std::path::absolute(dir).ok() });
    move |src| saved_here(src, dir.as_deref()?).filter(|_| here || Path::new(&src.path).is_absolute())
}

/// The sessions Undo and Redo can bring back that are in the folder of the session file `file`. A
/// folder that differs from it in spelling is only looked up where the automation roots let it be
/// read: resolving a link there could otherwise reach another computer.
fn past_sessions_beside<'a>(e: &'a mut Engine, file: &'a Path) -> impl Iterator<Item = &'a mut Arc<Session>> {
    e.past_sessions().filter(|doc| beside(doc, file))
}

/// Whether the session `doc` is in the folder of the session file `file`, looked up as
/// [`past_sessions_beside`] does.
fn beside(doc: &Session, file: &Path) -> bool {
    doc.folder.as_deref().zip(file.parent()).is_some_and(|(a, b)| a == b || (crate::file_access::check_read(a).is_ok() && super::same_path(a, b)))
}

/// Marks the sources of the open session and of the sessions Undo and Redo can bring back, beside the
/// session file `file`, that name one file for different audio as not saved yet: the file holds the
/// audio of only one of them, and which one isn't known. Their audio is in the pool, so the save
/// writes it under a free name, or finds a file that already holds the same bytes. Sources with the
/// same id, or with the same audio in the pool, are the same audio.
fn separate_clashing_files(e: &mut Engine, file: &Path) {
    let Some(dir) = file.parent() else { return };
    let mut named: std::collections::HashMap<String, Vec<_>> = std::collections::HashMap::new();
    let mut collect = |doc: &Session| {
        for src in &doc.sources {
            if let Some((audio, path)) = doc.pool.get(src.id).zip(saved_here(src, dir)) {
                // A source unchanged across the history is one entry, so the comparison below is over
                // the distinct (id, audio) pairs a path has.
                let seen = named.entry(path).or_default();
                if !seen.iter().any(|(id, a)| *id == src.id && Arc::ptr_eq(a, audio)) {
                    seen.push((src.id, Arc::clone(audio)));
                }
            }
        }
    };
    if beside(e.session(), file) {
        collect(e.session());
    }
    for doc in past_sessions_beside(e, file) {
        collect(doc);
    }
    named.retain(|_, v| v.iter().any(|(id, audio)| v.iter().any(|(other, b)| id != other && !Arc::ptr_eq(audio, b))));
    if named.is_empty() {
        return;
    }
    let clashes = |doc: &Session| {
        doc.sources.iter().any(|src| doc.pool.get(src.id).is_some() && saved_here(src, dir).is_some_and(|path| named.contains_key(&path)))
    };
    let mark = |doc: &mut Session| {
        for src in &mut doc.sources {
            if doc.pool.get(src.id).is_some() && saved_here(src, dir).is_some_and(|path| named.contains_key(&path)) {
                src.unsaved = true;
            }
        }
    };
    if beside(e.session(), file) && clashes(e.session()) {
        mark(e.session_mut());
    }
    for doc in past_sessions_beside(e, file) {
        if clashes(doc) {
            mark(Arc::make_mut(doc));
        }
    }
}

/// The audio files, by their path from the session's folder, that Undo and Redo can bring back to the
/// session file `file` and that aren't there any more: its folder was moved, say.
fn gone_files(e: &mut Engine, file: &Path) -> std::collections::HashSet<String> {
    let mut found = std::collections::HashMap::new();
    let Some(dir) = file.parent() else { return Default::default() };
    for doc in e.past_sessions() {
        for path in doc.sources.iter().filter_map(saved_beside(doc, file)) {
            found.entry(path).or_insert_with_key(|path| super::file_found(dir.join(path)));
        }
    }
    found.into_iter().filter(|(_, found)| !found).map(|(path, _)| path).collect()
}

/// The names of the files `gone` were free for the save at `file` to give to other audio, and one
/// written ahead of it can have such a name already: then `saved`, the session as it was saved, has
/// it for another source. A session Undo or Redo brings back with one of them has to have its own
/// audio written again.
fn write_again_after_undo(e: &mut Engine, saved: &Session, file: &Path, gone: &std::collections::HashSet<String>) {
    let Some(dir) = file.parent() else { return };
    // Sources can share a file. One that has it still, or that sounds the same, needs nothing.
    let mut named: std::collections::HashMap<String, Vec<&Source>> = std::collections::HashMap::new();
    for src in &saved.sources {
        if let Some(path) = saved_here(src, dir) {
            named.entry(path).or_default().push(src);
        }
    }
    for doc in e.past_sessions() {
        let saved_path = saved_beside(doc, file);
        let again = |s: &Session, src: &Source| {
            let Some((audio, path)) = s.pool.get(src.id).zip(saved_path(src)) else { return false };
            let same = |now: &&Source| now.id == src.id || saved.pool.get(now.id).is_some_and(|a| Arc::ptr_eq(a, audio));
            gone.contains(&path) || named.get(&path).is_some_and(|now| !now.iter().any(same))
        };
        let ids: Vec<_> = doc.sources.iter().filter(|src| again(doc, src)).map(|src| src.id).collect();
        mark_unsaved(doc, &ids);
    }
}

/// A save at `file` that failed, or a copy of the session saved there, can have written the files
/// `given` under names of audio whose files were gone, and the next save would take them for that
/// audio's: the session, and those Undo and Redo bring back, have to have it written again. So does the
/// audio of a file left unfinished. Only those names count: while a drive is away nothing is written,
/// and its files come back with it. [`still_write_again`] keeps the marks when the command that saved
/// is undone.
fn write_again_where_taken(e: &mut Engine, file: &Path, given: &NewFiles) {
    let Some(dir) = file.parent().filter(|_| !given.is_empty()) else { return };
    // The same file can have another name on a disk that ignores case, or how an accent is stored.
    // Where a link leads is only looked up in folders the automation roots let be read. The disk can
    // be away by now, so names that differ in case count as one without asking it: at worst, audio
    // that has a file of its own is written once more.
    let on_disk = |path: &str| Some(dir.join(path)).filter(|p| crate::file_access::check_read(p).is_ok()).map(|p| super::file_key(&p));
    let found: Vec<_> = given.iter().map(|(path, new)| (path.to_lowercase(), on_disk(path), new)).collect();
    let now_at = |path: &str| -> Vec<&NewFile> {
        if let Some(new) = given.get(path) {
            return vec![new];
        }
        let (lower, key) = (path.to_lowercase(), on_disk(path));
        found.iter().filter(|(name, at, _)| *name == lower || (key.is_some() && *at == key)).map(|(.., new)| *new).collect()
    };
    // The versions in the history mostly name the same files: each is looked up on disk once.
    let mut looked_up = std::collections::HashMap::new();
    let mut again = |s: &Session| -> Vec<_> {
        let taken = |src: &&Source| {
            let Some((audio, path)) = s.pool.get(src.id).zip(saved_here(src, dir)) else { return false };
            let own = |new: &NewFile| new.whole && (Arc::ptr_eq(&new.audio, audio) || new.sources.contains(&src.id));
            looked_up.entry(path).or_insert_with_key(|path| now_at(path)).iter().any(|new| !own(new))
        };
        s.sources.iter().filter(taken).map(|src| src.id).collect()
    };
    for doc in past_sessions_beside(e, file) {
        mark_unsaved(doc, &again(doc));
    }
    let now = beside(e.session(), file).then(|| again(e.session()));
    if let Some(ids) = now.filter(|ids| !ids.is_empty()) {
        let s = e.session_mut();
        s.sources.iter_mut().filter(|src| ids.contains(&src.id)).for_each(|src| src.unsaved = true);
    }
}

/// After a failed save: the audio of the session, and of those Undo and Redo bring back, whose own file went
/// away while the session was open is only in memory, wherever the save was to and whichever file it failed at.
/// It has to be written by the next one. With the session's whole folder away, its files come back with it.
fn write_again_if_gone(e: &mut Engine) {
    let Some(dir) = e.session().folder.clone() else { return };
    // The empty folder of a bare file name is the working folder, which is there.
    if !dir.as_os_str().is_empty() && !super::folder_found(&dir) {
        return;
    }
    let mut looked_up = std::collections::HashMap::new();
    let mut gone = |s: &Session| -> Vec<_> {
        let mut is_gone = |path: String| {
            let file = dir.join(&path);
            // (a file the automation roots don't let be read may well be there)
            *looked_up.entry(path).or_insert_with(|| crate::file_access::check_read(&file).is_ok() && !super::file_found(&file))
        };
        let in_memory = s.sources.iter().filter(|src| s.pool.get(src.id).is_some());
        in_memory.filter_map(|src| saved_here(src, &dir).filter(|path| is_gone(path.clone())).map(|_| src.id)).collect()
    };
    for doc in past_sessions_beside(e, &dir.join("session.scraft")) {
        mark_unsaved(doc, &gone(doc));
    }
    let ids = gone(e.session());
    if !ids.is_empty() {
        e.session_mut().sources.iter_mut().filter(|src| ids.contains(&src.id)).for_each(|src| src.unsaved = true);
    }
}

/// `before`, the document from before a command that failed and left `now`, with the audio marked that
/// `now` has to write again: the failed save gave its file to other audio, and that file is still there.
pub(crate) fn still_write_again(mut before: Arc<Session>, now: &Session) -> Arc<Session> {
    let again: std::collections::HashSet<_> = now.sources.iter().filter(|src| src.unsaved).map(|src| (src.id, src.path.as_str())).collect();
    let marked = |src: &&Source| !src.unsaved && again.contains(&(src.id, src.path.as_str()));
    let ids: Vec<_> = before.sources.iter().filter(marked).map(|src| src.id).collect();
    mark_unsaved(&mut before, &ids);
    before
}

/// Have the audio of the sources `ids` of `doc` written by its next save.
fn mark_unsaved(doc: &mut Arc<Session>, ids: &[soundcraft_model::SourceId]) {
    if !ids.is_empty() {
        Arc::make_mut(doc).sources.iter_mut().filter(|src| ids.contains(&src.id)).for_each(|src| src.unsaved = true);
    }
}

/// Audio replaced, with what plays instead.
type Moved = Vec<(Arc<SourceAudio>, Arc<SourceAudio>)>;

/// Makes the streamed sources of `s` play the files the save at `saved` names (converted at `quality`).
/// Returns the audio replaced, and what to say about the files saved that can't be opened, so that the
/// ones they were copied from still play. The sources in `left_out` were not saved.
fn rebind_streams(
    s: &mut Session,
    saved: &Path,
    quality: SrcQuality,
    left_out: &[(usize, Source)],
    overviews: Option<&Overviews>,
    protect_streams: bool,
) -> (Moved, Vec<String>) {
    let (mut moved, mut stuck) = (Moved::new(), Vec::new());
    let rate = s.sample_rate.hz();
    let mut files = DecodedFiles::new();
    for (i, src) in s.sources.clone().into_iter().enumerate() {
        if linked(&src) || left_out.iter().any(|(k, _)| *k == i) {
            continue;
        }
        let Some(old) = s.pool.get(src.id).cloned() else { continue };
        let Some(st) = soundcraft_mix::streamed(&old) else { continue };
        let Ok(abs) = stored_path(&src.path, saved) else { continue };
        // A save that left the media where it was keeps the take that was opened, even when
        // another program has replaced the file since; Save As plays the copy it wrote.
        if super::same_path(st.path(), &abs) {
            continue;
        }
        // From disk as before, however short it is.
        #[cfg(not(target_arch = "wasm32"))]
        let before = super::stamp(&abs);
        match decode_file(&mut files, &abs, rate, quality, Hold { whole: false, room: 0 }, overviews) {
            Ok(audio) => {
                // Even a truncated WAV may open. Do not trade a full recovery
                // stream for a shorter file and retire the checkpoint.
                if protect_streams
                    && let Some(why) = cut_short(&src, &audio)
                    && cut_short(&src, &old).is_none()
                {
                    stuck.push(why);
                    continue;
                }
                s.pool.insert(src.id, Arc::clone(&audio));
                #[cfg(not(target_arch = "wasm32"))]
                super::note_saved(&audio, abs, rate, before);
                moved.push((old, audio));
            }
            Err(err) => stuck.push(format!(
                "{}: saved, but the saved file can't be opened, so it still plays from {} until the session is opened again: {err}",
                src.name,
                st.path().display()
            )),
        }
    }
    // Once every copy is open: opening them can take longer than what is read ahead lasts.
    for (old, new) in &moved {
        soundcraft_mix::hand_over(old, new);
    }
    (moved, stuck)
}

/// Write a copy of the session (and any audio it needs) without touching the open document —
/// used for autosave / crash recovery. Audio already written for a source is reused.
pub fn save_copy(e: &Engine, path: &str) -> Result<usize> {
    write_session(e.session(), path, true, &mut NewFiles::new(), None, None, None).map(|(_, n, ..)| n)
}

/// Report what can be packaged from the open document, without reading or writing a destination.
/// Streamed audio is checked against its opened metadata here and decoded by the writer on Save.
pub fn session_copy_preview(e: &Engine) -> serde_json::Value {
    use std::collections::BTreeSet;
    fn note(issues: &mut Vec<String>, detail: impl FnOnce() -> String) {
        if issues.len() < 24 {
            issues.push(detail());
        }
    }
    let s = e.session();
    let mut declared = BTreeSet::new();
    let mut linked_count = 0usize;
    let mut missing = 0usize;
    let mut invalid = 0usize;
    let mut issues = Vec::new();
    for src in &s.sources {
        linked_count += usize::from(linked(src));
        if !declared.insert(src.id) {
            invalid += 1;
            note(&mut issues, || format!("Duplicate audio source {}", src.id.0));
            continue;
        }
        let Some(audio) = s.pool.get(src.id) else {
            missing += 1;
            note(&mut issues, || {
                // The source path would need to be made absolute in another folder.
                if Path::new(&src.path).is_relative() && s.folder.as_ref().is_some_and(|base| base.to_str().is_none()) {
                    format!("Missing audio source {}: its file path is not valid Unicode", src.id.0)
                } else {
                    format!("Missing audio source {}", src.id.0)
                }
            });
            continue;
        };
        let buffer = &audio.buffer;
        let stream = soundcraft_mix::streamed(audio).is_some();
        let frames = soundcraft_mix::source_frames(audio);
        let channels = buffer.channels.len();
        let (expected, rounding) = expected_frames(src, audio);
        if channels == 0
            || frames == 0
            || channels != usize::from(src.channels)
            || (frames as u64).abs_diff(expected) > rounding
            || buffer.sample_rate != s.sample_rate.hz()
            || src.sample_rate == 0
            || frames.checked_mul(channels).is_none_or(|samples| !stream && samples > MAX_IMPORT_SAMPLES)
            || (!stream && buffer.channels.iter().any(|channel| channel.len() != frames))
        {
            invalid += 1;
            note(&mut issues, || format!("Invalid audio shape or rate for source {}", src.id.0));
        }
    }
    let referenced: BTreeSet<_> = s
        .tracks
        .iter()
        .flat_map(|track| {
            track
                .playlists
                .iter()
                .flat_map(|playlist| playlist.clips.iter().filter_map(|clip| clip.source()))
                .chain(track.mixer.inserts.iter().flatten().filter_map(|insert| insert.sample))
                .chain(track.instrument.iter().filter_map(|insert| insert.sample))
        })
        .collect();
    for id in referenced.difference(&declared) {
        invalid += 1;
        note(&mut issues, || format!("A clip or sampler references undeclared audio {}", id.0));
    }
    serde_json::json!({
        "ready": missing == 0 && invalid == 0,
        "audio_source_count": s.sources.len(),
        "missing_audio": missing,
        "linked_audio": linked_count,
        "invalid_audio": invalid,
        "external_video_count": s.videos.len(),
        "full_session_portability": "not_assessed",
        "issues": issues
    })
}

/// File › Save Session Copy In: a normal session folder that does not rename, retarget or
/// clean the session that stays open. Returns how many audio files were written, and what could
/// not be copied because its original can't be read any more: the copy links to it, as a save does.
pub fn save_session_copy(e: &mut Engine, path: &str) -> Result<(usize, Vec<String>)> {
    save_session_copy_to(e, super::session_file(path)).map(|(_, count, _, warnings)| (count, warnings))
}

/// Save to the same resolved name checked by the command, including an extensionless file that
/// may disappear between the replace confirmation and the write.
pub(crate) fn save_session_copy_to(e: &mut Engine, file: PathBuf) -> Result<(PathBuf, usize, usize, Vec<String>)> {
    let preview = session_copy_preview(e);
    if preview["ready"] != true {
        return Err(EngineError::BadParams(
            "session.save_copy".into(),
            format!("Restore the missing or invalid audio before copying: {}", preview["issues"]),
        ));
    }
    if cfg!(target_arch = "wasm32") {
        // Generate the bundle without renaming or cleaning the working document.
        let mut session = e.session().clone();
        if let Some(stem) = file.file_stem().and_then(OsStr::to_str).filter(|s| !s.is_empty()) {
            session.name = stem.into();
        }
        let (bytes, bundled) = super::bundle::session_bundle(&session)?;
        let file = format!("{}.{}", super::sanitize_name(&session.name), super::bundle::BUNDLE_EXTENSION);
        super::write_file(&file, &bytes)?;
        return Ok((PathBuf::from(file), bundled.sources.iter().filter(|x| bundled.pool.contains(x.id)).count(), 0, Vec::new()));
    }
    let bad = |message: &str| EngineError::BadParams("session.save_copy".into(), message.into());
    crate::file_access::check_write(&file).map_err(EngineError::Io)?;
    // Traversal under a missing folder may acquire a different meaning when the writer creates
    // it; refuse ambiguous paths before creating any directories. An existing alias is resolved
    // normally by the destination comparison.
    if file.components().any(|c| matches!(c, std::path::Component::ParentDir)) && file.parent().is_some_and(|parent| !super::folder_resolves(parent))
    {
        return Err(bad("choose a destination without parent traversal through a missing folder"));
    }
    if let Some(open) = e.path.as_deref().map(Path::new)
        && (super::same_save_destination(open, &file) || super::same_save_destination(open, &file.with_extension("scraft.tmp")))
    {
        return Err(bad("choose a destination other than the open session"));
    }
    let mut given = NewFiles::new();
    let mut left_out = LeftOut::default();
    let saved = write_session_at(
        e.session(),
        file.clone(),
        false,
        &mut given,
        Some(&mut left_out),
        super::Publish { confirm: None, explicit_copy: true, fingerprint: None },
    );
    // Beside the open session, whose own files can be gone from there, the copy can take their names.
    write_again_where_taken(e, &file, &given);
    if let Some(kept) = &mut e.saved_copy {
        *kept = super::SavedCopy { file, given };
    }
    saved.map(|(saved, n, path, _)| (path, n, saved.sources.iter().filter(|src| linked(src)).count(), left_out.why))
}

/// Tells `open` which files `exporter`, an engine made from its session, wrote for the copy it saved:
/// the copy can have taken names of the open session's own audio (see [`save_session_copy`]).
pub fn follow_saved_copy(open: &mut Engine, exporter: &mut Engine) {
    if let Some(super::SavedCopy { file, given }) = exporter.saved_copy.take() {
        write_again_where_taken(open, &file, &given);
    }
}

/// Open a `.scraft` session and decode its audio files (files that are missing or were cut short are reported,
/// not fatal). A backup in `Backups/` opens as a session not saved yet: its audio is the original's, and Save asks
/// where to put it instead of writing into `Backups/`.
pub fn open_session(e: &mut Engine, path: impl AsRef<Path>) -> Result<Vec<String>> {
    let path = path.as_ref();
    if let Some(opened) = e.open_offered(path) {
        return opened;
    }
    let mut reader = SourceReader::new(e, 0, DecodedAudioUse::default());
    reader.overviews = Overviews::of_session(path, e);
    let loaded = load_session(reader, path, path, None, &OpenProgress::default())?;
    Ok(install_session(e, loaded))
}

/// [`open_session`], following the media paths in it as if they were stored in the session file
/// `links` (crash recovery: the session written beside the autosave, its paths from the original).
/// `origin` is the session file it is saved to, for the full paths [`followed_from`] takes from it.
pub(crate) fn open_session_linked(e: &mut Engine, path: &Path, links: &Path, origin: Option<&Path>) -> Result<Vec<String>> {
    // A never-saved session uses the checkpoint itself as its link base.
    // Even then, writing a waveform cache in it would change its contents.
    let reader = SourceReader::new(e, 0, DecodedAudioUse::default());
    let loaded = load_session(reader, path, links, origin, &OpenProgress::default())?;
    Ok(install_session(e, loaded))
}

/// Read the session at `path` and the audio it names with `reader`, changing nothing.
pub(super) fn load_session(
    mut reader: SourceReader,
    path: &Path,
    links: &Path,
    origin: Option<&Path>,
    progress: &OpenProgress,
) -> Result<LoadedSession> {
    let text = read_session_text(path)?;
    let seen = blake3::hash(text.as_bytes());
    let mut s = Session::from_json(&text).map_err(|err| EngineError::Io(err.to_string()))?;
    let original = backup_original(path, &s);
    let links = original.as_deref().unwrap_or(links);
    let dir = original.as_deref().unwrap_or(path).parent().map(Path::to_path_buf).unwrap_or_default();
    // A backup's waveforms are the original's: nothing is kept in `Backups/`.
    if let Some(original) = &original {
        reader.overviews = reader.overviews.take().and_then(|o| o.beside(original));
    }
    let mut missing = Vec::new();
    let samples: std::collections::HashSet<_> = s.tracks.iter().flat_map(crate::plugin_sources).collect();
    reader.rate = s.sample_rate.hz();
    progress.begin(&s);
    let mut order: Vec<_> = s.sources.iter_mut().collect();
    // Then what can't play from disk, so that a file that can doesn't take the memory it needs.
    order.sort_by_key(|x| (!samples.contains(&x.id), may_stream(x, reader.rate)));
    for src in order {
        progress.check()?;
        let from = followed_from(&src.path, links, origin);
        match reader.read(src, from, samples.contains(&src.id)) {
            Ok(audio) => {
                missing.extend(cut_short(src, &audio));
                s.pool.insert(src.id, audio);
            }
            Err(err) => missing.push(err),
        }
        progress.read(weight(src));
    }
    progress.check()?;
    missing.extend(relink_videos_saved_to(&mut s, links, origin));
    s.folder = Some(dir);
    // The name Save suggests, so the backup isn't put over the original without a thought.
    if original.is_some()
        && let Some(stem) = path.file_stem().and_then(OsStr::to_str)
    {
        s.name = stem.to_owned();
    }
    Ok(LoadedSession { session: s, path: path.to_path_buf(), backup: original.is_some(), missing, seen })
}

/// Whether the file of `src` can play from disk in a session at `rate`, by what the session it is named in says of it.
pub(crate) fn may_stream(src: &Source, rate: u32) -> bool {
    use soundcraft_model::FileFormat::{Aiff, Mxf, Wav};
    src.sample_rate == rate && matches!(src.format, Wav | Aiff | Mxf)
}

/// Make a session [`load_session`] read the open one. Returns the media that couldn't be loaded.
pub(super) fn install_session(e: &mut Engine, loaded: LoadedSession) -> Vec<String> {
    let LoadedSession { session, path, backup, missing, seen } = loaded;
    e.replace_session(session);
    // Save writes back to `e.path`, which is text: a session at a name that isn't valid Unicode
    // opens as if never saved, rather than saving to a name with replacement characters.
    e.path = if backup { None } else { path.to_str().map(str::to_owned) };
    e.file_seen = (!backup).then_some(seen);
    for m in &missing {
        e.message(format!("missing media: {m}"));
    }
    missing
}

/// The sources the session file `file` names, in its folder and without their audio: what opening it would play.
pub(crate) fn sources_of(file: &Path) -> Result<Session> {
    let Session { sources, .. } = Session::from_json(&read_session_text(file)?).map_err(|err| EngineError::Io(err.to_string()))?;
    Ok(Session { sources, folder: file.parent().map(Path::to_path_buf), ..Session::default() })
}

/// A fingerprint of what `file` holds, if it can be read.
pub(crate) fn held_by(file: &Path) -> Option<blake3::Hash> {
    super::read_file(file).ok().map(|bytes| blake3::hash(&bytes))
}

/// Whether `command` would save the open session over its own `file` after another copy of the app, or
/// another program, changed that file. What is in the file is compared with what it held when the session was
/// opened or last saved, never its date. When no fingerprint is stored (for instance after recovering while the
/// file was missing or unreadable), a file that is still gone saves without asking, while one that is now
/// present counts as changed. A file that is there but can't be read counts as changed; one that is gone
/// doesn't. Where the automation roots don't allow reading the file, nothing is compared.
pub fn changed_on_disk(e: &Engine, command: &str, file: &Path) -> bool {
    let Some(own) = e.path.as_deref().map(Path::new) else { return false };
    if !matches!(command, "session.save" | "session.save_as") || !super::same_path(own, file) || crate::file_access::check_read(own).is_err() {
        return false;
    }
    held_by(own).map_or_else(|| super::writable_entry_found(own), |now| Some(now) != e.file_seen)
}

/// The session file to follow the stored path `stored` from: `links`, or `origin` for a full path that
/// only opens from there. Full paths are followed onto the network share of the session file alone, and
/// after Undo past a Save As the session being saved to can be on another share than `links`.
pub(crate) fn followed_from<'a>(stored: &str, links: &'a Path, origin: Option<&'a Path>) -> &'a Path {
    origin.filter(|o| Path::new(stored).is_absolute() && stored_path(stored, links).is_err() && stored_path(stored, o).is_ok()).unwrap_or(links)
}

/// The session file that `s`, read from `path`, is a backup of (`Song.scraft` for
/// `Backups/Song backup 3.scraft`): a backup is a copy of that file, so its paths mean that file's
/// folder. A session saved in `Backups/` by hand has the name of its own file and is no backup, and
/// neither is one renamed there to look like one, with no such original and another name in it.
pub(crate) fn backup_original(path: &Path, s: &Session) -> Option<PathBuf> {
    // (as given when the working directory is gone: the names below are all it takes)
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let (stem, ext) = (path.file_stem()?.to_str()?, path.extension()?.to_str()?);
    // Windows and Mac open a file by its name in any case.
    let (name, number) = stem.split_at_checked(stem.to_ascii_lowercase().rfind(" backup ")?)?;
    let number = number.get(" backup ".len()..)?;
    let folder = path.parent().filter(|f| f.file_name().is_some_and(|n| n.eq_ignore_ascii_case("Backups")))?;
    // Only the numbers `back_up` gives count, written as it writes them.
    let numbered = number.parse::<u32>().is_ok_and(|n| (1..=super::BACKUP_RUN_LIMIT).contains(&n) && n.to_string() == number);
    if !numbered || super::is_named(&path, &s.name) {
        return None;
    }
    let original = folder.with_file_name(format!("{name}.{ext}"));
    // A backup of a file renamed outside SoundCraft still has the older name in it.
    (super::is_named(&path, &format!("{} backup {number}", s.name)) || super::is_file(&original)).then_some(original)
}

/// Decode one source's audio file at the session rate, converting at `quality`, into a session with `room` left for it.
pub(super) fn decode_source(
    bytes: &[u8],
    ext: Option<&str>,
    rate: u32,
    quality: SrcQuality,
    room: u64,
) -> std::result::Result<Arc<SourceAudio>, String> {
    let (info, buf) = decode_whole(bytes, ext, room)?;
    let (limit, why) = limit_within(room, MAX_IMPORT_SAMPLES, "too large to load");
    let buf = at_rate(buf, rate, quality, limit).map_err(|e| e.message(why))?;
    let audio = Arc::new(SourceAudio::new(buf));
    super::in_memory::note(&audio, &info, rate);
    Ok(audio)
}

/// What to report of `src` when its file held less audio than the session saved for it, as a file does that
/// was cut off while it was copied. The audio there is plays; the rest of `src` is silent.
pub(crate) fn cut_short(src: &Source, audio: &SourceAudio) -> Option<String> {
    let frames = soundcraft_mix::source_frames(audio) as u64;
    let (expected, rounding) = expected_frames(src, audio);
    (frames.saturating_add(rounding) < expected)
        .then(|| format!("{}: its audio is shorter than the session expects ({frames} of {expected} frames)", src.path))
}

/// The length to save for `src` when it goes on at the rate of `audio`: that of `audio`. Of a file that was cut off,
/// the length it should have, so that opening names it again until it is whole. Not of a recording that opens only at
/// its saved length ([`length_checked`]): with another one it would be offline.
pub(crate) fn frames_to_save(src: &Source, audio: &SourceAudio) -> u64 {
    let frames = soundcraft_mix::source_frames(audio) as u64;
    if length_checked(src) {
        return frames;
    }
    let (expected, rounding) = expected_frames(src, audio);
    frames.max(expected.saturating_sub(rounding))
}

/// Whether opening `src` at its own rate takes only a file that holds exactly as many frames as `src` says
/// (on the desktop: [`SourceReader::read`] verifies it).
fn length_checked(src: &Source) -> bool {
    src.media_identity.is_some() || (src.reference.external && src.reference.digest.is_some())
}

/// The length the session expects of `src` at the rate of `audio`, and how many frames rounding may take from it.
/// Audio brought into a session at another rate has another length, rounded there and here. Not `resampled_len`,
/// which ends at the longest audio a conversion in memory gives.
fn expected_frames(src: &Source, audio: &SourceAudio) -> (u64, u64) {
    let (from, to) = (u64::from(src.sample_rate), u64::from(audio.buffer.sample_rate));
    if from == to || from == 0 { (src.frames, 0) } else { (src.frames.saturating_mul(to) / from, to.div_ceil(from) + 1) }
}

/// Whether a session plays `src` from a file outside it, which saving leaves where it is.
pub(crate) fn linked(src: &Source) -> bool {
    src.reference.external || src.media_identity.is_some()
}

/// What may be held in memory of a file that is loaded.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Hold {
    /// All of it, however long it is: a sampler reads its sample directly.
    pub(crate) whole: bool,
    /// The most samples there is room for.
    pub(crate) room: u64,
}

impl Hold {
    /// How many samples a file that can play from disk has to hold to do so.
    pub(super) fn stream_from(self) -> Option<u64> {
        (!self.whole).then(|| stream_min_samples().min(room_beside_disk(self.room).saturating_add(1)))
    }
}

/// Reads the audio files a session names.
pub(crate) struct SourceReader {
    rate: u32,
    /// What a file at another rate is converted at ([`Engine::src_quality`]).
    quality: SrcQuality,
    /// What the session holds in memory so far.
    held: DecodedAudioUse,
    files: DecodedFiles,
    /// Where the overviews of takes played from disk are kept; `None` builds them each time.
    pub(super) overviews: Option<Overviews>,
    #[cfg(any(unix, windows))]
    finder: super::managed::Finder,
    /// This computer's Media Folders, also where `finder` leaves the search for later.
    #[cfg(any(unix, windows))]
    folders: super::managed::Settings,
    /// The verified recordings read so far, by the path and digest saved for them.
    #[cfg(any(unix, windows))]
    recordings: std::collections::HashMap<(String, Option<[u8; 32]>), Vec<(Source, Found)>>,
}

/// Where a source's file is, its audio and, for an identified recording, its digest.
type Found = std::result::Result<(PathBuf, Arc<SourceAudio>, Option<[u8; 32]>), String>;

impl SourceReader {
    /// A reader for a session at `rate` that holds `held` in memory already, looking for identified
    /// recordings in `e`'s Media Folders.
    pub(crate) fn new(e: &Engine, rate: u32, held: DecodedAudioUse) -> Self {
        Self {
            rate,
            quality: e.src_quality(),
            held,
            files: DecodedFiles::new(),
            overviews: None,
            #[cfg(any(unix, windows))]
            finder: super::managed::Finder::new(e),
            #[cfg(any(unix, windows))]
            folders: e.media_catalog.clone(),
            #[cfg(any(unix, windows))]
            recordings: Default::default(),
        }
    }

    /// The audio of `src`, a source of the session file `links`. For a linked source, notes where
    /// its file is or why it is offline. `whole` is [`Hold::whole`].
    pub(crate) fn read(&mut self, src: &mut Source, links: &Path, whole: bool) -> std::result::Result<Arc<SourceAudio>, String> {
        let found = self.find(src, links, Hold { whole, room: self.held.remaining() });
        if let Ok((_, audio, _)) = &found {
            self.held.charge_source(audio);
        }
        if linked(src) {
            src.reference.location = Some(found.as_ref().map(|(path, ..)| path.clone()).map_err(Clone::clone));
            src.reference.digest = src.reference.digest.or(found.as_ref().ok().and_then(|(_, _, digest)| *digest));
            return found.map(|(_, audio, _)| audio).map_err(|why| format!("{}: {why}", src.name));
        }
        found.map(|(_, audio, _)| audio)
    }

    fn find(&mut self, src: &Source, links: &Path, hold: Hold) -> Found {
        let saved = stored_path(&src.path, links).map_err(|why| format!("{}: {why}", src.path));
        #[cfg(any(unix, windows))]
        if length_checked(src) {
            let key = (src.path.clone(), src.reference.digest);
            let same = |x: &Source| {
                x.media_identity == src.media_identity && (x.frames, x.channels, x.sample_rate) == (src.frames, src.channels, src.sample_rate)
            };
            if let Some((_, found)) = self.recordings.get(&key).and_then(|r| r.iter().find(|(x, _)| same(x))) {
                return found.clone();
            }
            let found = self.find_recording(src, saved, hold);
            self.recordings.entry(key).or_default().push((src.clone(), found.clone()));
            return found;
        }
        // Legacy external links without either a digest or an ID still open by path.
        let path = saved?;
        let audio = decode_file(&mut self.files, &path, self.rate, self.quality, hold, self.overviews.as_ref())?;
        Ok((path, audio, None))
    }

    /// Only an embedded identity allows searching Media Folders after the saved path fails.
    #[cfg(any(unix, windows))]
    fn find_recording(&mut self, src: &Source, saved: std::result::Result<PathBuf, String>, hold: Hold) -> Found {
        use super::managed::{Want, load_source};
        let want = Want { rate: self.rate, quality: self.quality, hold, overviews: self.overviews.as_ref() };
        // A digestless AAF path is only a hint. Import may have refused it
        // because copies disagreed. Never grant it a digest by reopening.
        let unresolved = src.reference.digest.is_none() && matches!(src.media_identity, Some(soundcraft_model::MediaIdentity::Mxf { .. }));
        if unresolved && !self.finder.enabled() {
            return Err("unverified MXF recording: scan Media Folders to resolve it".into());
        }
        let why = match &saved {
            // The session's own audio beside it is used wherever it is; a linked recording was on the drive.
            Ok(path) if linked(src) && self.folders.left_behind(path) => format!("{}: its drive isn't connected", path.display()),
            Ok(path) => match if unresolved { self.finder.load_candidate(src, path, None, want) } else { load_source(src, path, want) } {
                Ok(loaded) => {
                    if unresolved && let Some(identity) = &src.media_identity {
                        self.finder.agrees(identity, path, loaded.digest, &|| false).map_err(|err| err.to_string())?;
                    }
                    return Ok((path.clone(), loaded.audio, Some(loaded.digest)));
                }
                Err(err) => err.to_string(),
            },
            Err(why) => why.clone(),
        };
        let Some(identity) = &src.media_identity else { return Err(why) };
        if !self.finder.enabled() {
            return Err(why);
        }
        let (path, digest) = self.finder.find_saved(identity, src.reference.digest, saved.as_deref().ok()).map_err(|err| format!("{why}; {err}"))?;
        let loaded = self.finder.load_candidate(src, &path, Some(digest), want).map_err(|err| format!("{why}; {err}"))?;
        Ok((path, loaded.audio, Some(loaded.digest)))
    }
}

type DecodedFiles = std::collections::HashMap<PathBuf, std::result::Result<Arc<SourceAudio>, String>>;

/// The audio of the file at `p` at `rate` (converted at `quality`), decoded the first time it is asked for. The error
/// names the file.
/// With [`Hold::whole`] the file is always decoded into memory; a file
/// first asked for that way stays in memory for every source sharing it, so ask for those first.
/// A file named in a session is hostile input too: a path that leaves the read root is not read.
fn decode_file(
    files: &mut DecodedFiles,
    p: &Path,
    rate: u32,
    quality: SrcQuality,
    hold: Hold,
    overviews: Option<&Overviews>,
) -> std::result::Result<Arc<SourceAudio>, String> {
    crate::file_access::check_read(p)?;
    files
        .entry(file_key(p))
        .or_insert_with(|| {
            if let Some(min) = hold.stream_from()
                && let Ok(Some(audio)) = stream_file(p, rate, min, overviews)
            {
                return Ok(audio);
            }
            let bytes = read_file(p).map_err(|_| p.display().to_string())?;
            decode_source(&bytes, p.extension().and_then(OsStr::to_str), rate, quality, hold.room).map_err(|err| format!("{}: {err}", p.display()))
        })
        .clone()
}

pub(crate) const STREAM_MIN_SAMPLES: u64 = 1 << 23;

#[cfg(test)]
thread_local! {
    static TEST_STREAM_MIN: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

pub(super) fn stream_min_samples() -> u64 {
    #[cfg(test)]
    if let Some(n) = TEST_STREAM_MIN.with(std::cell::Cell::get) {
        return n;
    }
    STREAM_MIN_SAMPLES
}

#[cfg(test)]
pub(crate) struct StreamThreshold;

#[cfg(test)]
impl StreamThreshold {
    pub(crate) fn set(samples: u64) -> StreamThreshold {
        TEST_STREAM_MIN.with(|l| l.set(Some(samples)));
        StreamThreshold
    }
}

#[cfg(test)]
impl Drop for StreamThreshold {
    fn drop(&mut self) {
        TEST_STREAM_MIN.with(|l| l.set(None));
    }
}

/// The file at `p` played from disk, if it can be and holds at least `min` samples, its overview kept
/// in `overviews` if given.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn stream_file(p: &Path, rate: u32, min: u64, overviews: Option<&Overviews>) -> std::result::Result<Option<Arc<SourceAudio>>, String> {
    match overviews {
        Some(o) => soundcraft_mix::open_streamed_kept(p, rate, min, &o.file_of(p)),
        None => soundcraft_mix::open_streamed(p, rate, min),
    }
}

#[cfg(target_arch = "wasm32")]
pub(super) fn stream_file(_: &Path, _: u32, _: u64, _: Option<&Overviews>) -> std::result::Result<Option<Arc<SourceAudio>>, String> {
    Ok(None)
}

#[cfg(test)]
mod save_tests {
    use super::super::{AudioBuffer, BACKUP_RUN_LIMIT, ChannelFormat, Clip, Engine, FileFormat, Range, TrackKind, back_up, copy_new, write_backup};
    use super::*;
    use serde_json::json;

    /// A new, empty scratch folder, removed again when the test ends, passed or not.
    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!("soundcraft-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_session_file_too_large_to_parse_is_refused_unread() {
        // #892: a session file is read whole and parsed; past the cap it is refused by its size.
        // The file's length is set, not written, so it takes no time or space to make.
        let dir = Scratch::new("huge-session");
        let path = dir.0.join("Huge.scraft");
        std::fs::File::create(&path).unwrap().set_len(crate::io::MAX_SESSION_BYTES + 1).unwrap();
        let mut e = crate::demo::demo_engine();
        let err = open_session(&mut e, &path).unwrap_err().to_string();
        assert_eq!(err, format!("{} is too large to open (over 256 MiB)", path.display()));
        assert_eq!(e.session().tracks.len(), crate::demo::demo_engine().session().tracks.len());
        let err = e.execute("file.import_session_data", &json!({"path": path.to_string_lossy()})).unwrap_err().to_string();
        assert!(err.contains("too large to open"), "{err}");
    }

    #[test]
    fn a_session_too_large_to_open_is_not_saved_and_leaves_nothing_behind() {
        // #892: what SoundCraft saves, it opens again. A refused save writes no audio and no
        // session; the limit is lowered for this test so a small session reaches it.
        let dir = Scratch::new("refused-save");
        let path = |p: &str| dir.0.join(p).to_string_lossy().into_owned();
        save_session(&mut with_take(0.5), &path("A/Song.scraft")).unwrap();
        let saved = std::fs::metadata(path("A/Song.scraft")).unwrap().len();
        let untouched = |sub: &str| assert!(!dir.0.join(sub).exists(), "{sub} was written");
        {
            let _limit = crate::io::SessionLimit::set(saved - 1);
            let mut e = with_take(0.5);
            let err = save_session(&mut e, &path("B/Song.scraft")).unwrap_err().to_string();
            assert_eq!(err, format!("{} is too large to save: over {} bytes, more than SoundCraft opens", path("B/Song.scraft"), saved - 1));
            assert!(e.is_dirty() && e.path.is_none());
            let err = e.execute("session.save_copy", &json!({"path": path("C/Song.scraft")})).unwrap_err().to_string();
            assert!(err.contains("too large to save"), "{err}");
            for sub in ["B", "C"] {
                untouched(sub);
            }
            // An open refuses the session saved before, now over the limit.
            let err = open_session(&mut Engine::default(), path("A/Song.scraft")).unwrap_err().to_string();
            assert!(err.contains("too large to open"), "{err}");
        }
        {
            // A template holds no audio or clips: a smaller limit refuses it.
            let _limit = crate::io::SessionLimit::set(100);
            std::fs::create_dir_all(dir.0.join("D")).unwrap();
            let err = with_take(0.5).execute("session.save_template", &json!({"path": path("D/Song.scraft")})).unwrap_err().to_string();
            assert!(err.contains("too large to save"), "{err}");
            untouched("D/Song.scraft");
        }
        // Checked before the audio file is named, against the longest name it can get: a
        // session at the limit plus that margin is saved, and is the same size as before.
        let _limit = crate::io::SessionLimit::set(saved + 5);
        save_session(&mut with_take(0.5), &path("B/Song.scraft")).unwrap();
        assert_eq!(std::fs::metadata(path("B/Song.scraft")).unwrap().len(), saved);
        assert_eq!(reopen(&path("B/Song.scraft")).session().sources.len(), 1);
    }

    #[test]
    fn a_saved_session_parses_as_it_did_through_a_tree() {
        // #892: parsing the text directly gives the document the `Value` round trip gave.
        let mut e = crate::demo::demo_engine();
        e.execute("mix.volume", &json!({"track": "Kick", "db": -7.0})).unwrap();
        let text = e.session().to_json().unwrap();
        let mut old: Session = serde_json::from_value(serde_json::from_str(&text).unwrap()).unwrap();
        old.sanitize();
        assert_eq!(Session::from_json(&text).unwrap(), old);
        let mut r = Engine::default();
        let dir = Scratch::new("reparse");
        let path = dir.0.join("Song.scraft").to_string_lossy().into_owned();
        save_session(&mut e, &path).unwrap();
        assert_eq!(open_session(&mut r, &path).unwrap(), Vec::<String>::new());
        assert_eq!(r.session().tracks, e.session().tracks);
    }

    /// Revert to Saved reloads the same session: a copied track marker whose track the saved file has can still be
    /// merged, and one whose track was made since the save is reported as skipped.
    #[test]
    fn revert_keeps_the_copied_track_markers_whose_tracks_are_saved() {
        let dir = Scratch::new("revert-markers");
        let path = dir.0.join("Song.scraft").to_string_lossy().into_owned();
        let mut s = Session::default();
        let saved = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        let mut e = Engine::new(s);
        save_session(&mut e, &path).unwrap();
        open_session(&mut e, &path).unwrap();
        e.execute("track.new", &json!({"count": 1})).unwrap();
        let added = e.session().tracks.iter().map(|t| t.id).find(|id| *id != saved).unwrap();
        e.execute("markers.add", &json!({"name": "Saved", "at": 10, "track": saved.0})).unwrap();
        e.execute("markers.add", &json!({"name": "Added", "at": 10, "track": added.0})).unwrap();
        e.execute("edit.select", &json!({"tracks": [saved.0, added.0], "start": 0, "end": 20})).unwrap();
        e.execute("edit.copy", &json!({})).unwrap();
        e.execute("session.revert", &json!({"replace": true})).unwrap();
        let out = e.execute("edit.paste_merge_markers", &json!({"at": 100})).unwrap();
        assert_eq!((out["added"].as_u64(), out["skipped"].as_u64()), (Some(1), Some(1)));
        assert!(e.session().markers.iter().any(|m| m.name == "Saved" && m.start == 110 && m.track == Some(saved)));
    }

    /// Revert to Saved keeps a copied track marker only for the saved file's own track: an ID that Undo made free and
    /// a later track took is another track, and so is any track once the file was written over by another session.
    #[test]
    fn revert_drops_copied_track_markers_whose_track_id_went_to_another_track() {
        let dir = Scratch::new("revert-reused-id");
        let path = dir.0.join("Song.scraft").to_string_lossy().into_owned();
        let mut e = Engine::new(Session::default());
        e.execute("track.new", &json!({"count": 1})).unwrap();
        let guitar = e.session().tracks[0].id;
        e.execute("session.save", &json!({"path": path})).unwrap();
        while e.session().track(guitar).is_some() {
            assert!(e.undo());
        }
        e.execute("track.new", &json!({"count": 1})).unwrap();
        assert_eq!(e.session().tracks[0].id, guitar, "the new track takes the undone track's ID");
        e.execute("markers.add", &json!({"name": "Vox", "at": 10, "track": guitar.0})).unwrap();
        e.execute("edit.select", &json!({"tracks": [guitar.0], "start": 0, "end": 20})).unwrap();
        e.execute("edit.copy", &json!({})).unwrap();
        e.execute("session.revert", &json!({"replace": true})).unwrap();
        assert!(e.session().track(guitar).is_some(), "the saved file has a track of that ID");
        let out = e.execute("edit.paste_merge_markers", &json!({"at": 100})).unwrap();
        assert_eq!((out["added"].as_u64(), out["skipped"].as_u64()), (Some(0), Some(1)));
        assert!(e.session().markers.is_empty());

        // The file written over by something else is no longer the session the markers were copied in.
        let mut e = Engine::new(Session::default());
        e.execute("track.new", &json!({"count": 1})).unwrap();
        e.execute("session.save", &json!({"path": path, "replace": true})).unwrap();
        let track = e.session().tracks[0].id;
        e.execute("markers.add", &json!({"name": "Lane", "at": 10, "track": track.0})).unwrap();
        e.execute("edit.select", &json!({"tracks": [track.0], "start": 0, "end": 20})).unwrap();
        e.execute("edit.copy", &json!({})).unwrap();
        let own = e.path.clone().unwrap();
        e.wrote_other_session(std::path::Path::new(&own));
        e.execute("session.revert", &json!({"replace": true})).unwrap();
        let out = e.execute("edit.paste_merge_markers", &json!({"at": 100})).unwrap();
        assert_eq!((out["added"].as_u64(), out["skipped"].as_u64()), (Some(0), Some(1)));
    }

    /// Undo and Redo alone make no track take another's ID: the track is the saved file's again.
    #[test]
    fn revert_keeps_copied_track_markers_after_an_undo_and_redo_of_the_saved_track() {
        let dir = Scratch::new("revert-undo-redo");
        let path = dir.0.join("Song.scraft").to_string_lossy().into_owned();
        let mut e = Engine::new(Session::default());
        e.execute("track.new", &json!({"count": 1})).unwrap();
        let guitar = e.session().tracks[0].id;
        e.execute("session.save", &json!({"path": path})).unwrap();
        assert!(e.undo());
        assert!(e.session().track(guitar).is_none());
        assert!(e.redo());
        e.execute("markers.add", &json!({"name": "Lane", "at": 10, "track": guitar.0})).unwrap();
        e.execute("edit.select", &json!({"tracks": [guitar.0], "start": 0, "end": 20})).unwrap();
        e.execute("edit.copy", &json!({})).unwrap();
        e.execute("session.revert", &json!({"replace": true})).unwrap();
        let out = e.execute("edit.paste_merge_markers", &json!({"at": 100})).unwrap();
        assert_eq!((out["added"].as_u64(), out["skipped"].as_u64()), (Some(1), Some(0)));
    }

    /// An Undo of what came after the save frees no ID the saved file uses.
    #[test]
    fn revert_keeps_copied_track_markers_after_an_undo_of_a_later_edit() {
        let dir = Scratch::new("revert-later-undo");
        let path = dir.0.join("Song.scraft").to_string_lossy().into_owned();
        let mut e = Engine::new(Session::default());
        e.execute("track.new", &json!({"count": 1})).unwrap();
        let saved = e.session().tracks[0].id;
        e.execute("session.save", &json!({"path": path})).unwrap();
        e.execute("track.new", &json!({"count": 1})).unwrap();
        assert!(e.undo());
        e.execute("markers.add", &json!({"name": "Lane", "at": 10, "track": saved.0})).unwrap();
        e.execute("edit.select", &json!({"tracks": [saved.0], "start": 0, "end": 20})).unwrap();
        e.execute("edit.copy", &json!({})).unwrap();
        e.execute("session.revert", &json!({"replace": true})).unwrap();
        let out = e.execute("edit.paste_merge_markers", &json!({"at": 100})).unwrap();
        assert_eq!((out["added"].as_u64(), out["skipped"].as_u64()), (Some(1), Some(0)));
    }

    /// #2920: a file that was cut off behind its header opens with the audio it still holds, and is named.
    #[test]
    fn opening_names_a_file_that_was_cut_off() {
        let dir = Scratch::new("cut-off");
        let path = dir.0.join("Song.scraft").to_string_lossy().into_owned();
        save_session(&mut with_take(0.5), &path).unwrap();
        let wav = dir.0.join("Audio Files/Audio 1_02.wav");
        let whole = std::fs::metadata(&wav).unwrap().len();
        std::fs::File::options().write(true).open(&wav).unwrap().set_len(whole / 2).unwrap();
        // Decoded into memory, then played from disk.
        for streamed in [false, true] {
            let _threshold = streamed.then(|| StreamThreshold::set(1));
            let mut e = Engine::default();
            let missing = open_session(&mut e, &path).unwrap();
            let audio = e.session().pool.get(e.session().sources[0].id).unwrap();
            assert_eq!(soundcraft_mix::streamed(audio).is_some(), streamed);
            let left = soundcraft_mix::source_frames(audio);
            assert!((1..4_800).contains(&left), "{left}");
            assert_eq!(missing, [format!("Audio Files/Audio 1_02.wav: its audio is shorter than the session expects ({left} of 4800 frames)")]);
            assert_eq!(e.execute("session.revert", &json!({"replace": true})).unwrap()["missing"], json!(missing));
        }
    }

    /// Longer than a conversion in memory gives, too.
    #[test]
    fn a_file_at_another_rate_is_measured_by_the_length_the_session_has() {
        let mut src = with_take(0.5).session().sources[0].clone();
        src.frames = 1 << 30;
        let audio = SourceAudio::new(AudioBuffer { sample_rate: 2 * src.sample_rate, channels: vec![vec![0.0; 10]] });
        let named = cut_short(&src, &audio).unwrap();
        assert!(named.ends_with(&format!("(10 of {} frames)", 1u64 << 31)), "{named}");
    }

    #[test]
    fn autosave_copy_leaves_document_untouched_and_reuses_audio() {
        let mut e = crate::demo::demo_engine();
        e.execute("mix.volume", &serde_json::json!({"track": "Kick", "db": -7.0})).unwrap();
        let dir = std::env::temp_dir().join(format!("soundcraft-autosave-{}", std::process::id()));
        let path = dir.join("Midnight Groove.scraft");
        let p = path.to_string_lossy().into_owned();
        let n1 = save_copy(&e, &p).unwrap();
        let n2 = save_copy(&e, &p).unwrap();
        assert!(n1 >= 5);
        assert_eq!(n2, 0, "second autosave must not rewrite audio");
        assert!(e.is_dirty() && e.path.is_none());
        let mut r = Engine::default();
        open_session(&mut r, &p).unwrap();
        assert_eq!(r.session().track_by_name("Kick").unwrap().mixer.volume_db, -7.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_partial_save_keeps_the_recovery_until_the_import_can_be_copied() {
        use crate::autosave::{Autosaver, leftovers, recover};
        let scratch = Scratch::new("recover-partial-import");
        let root = scratch.0.join("Autosave");
        let writer = Autosaver::new(root.clone());
        writer.write(with_take(0.5).session_arc(), None, None);
        writer.flush().unwrap();
        drop(writer);
        let left = leftovers(&root).remove(0);
        let mut e = Engine::default();
        assert!(recover(&mut e, &left).unwrap().is_empty());
        let wav = scratch.0.join("import.wav");
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 60_000]] };
        let bytes = craft_audio::encode(&audio, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap();
        std::fs::write(&wav, &bytes).unwrap();
        let _threshold = StreamThreshold::set(10_000);
        e.execute("file.import_audio", &json!({"path": wav})).unwrap();
        std::fs::write(&wav, b"gone").unwrap();
        let path = scratch.0.join("Project/Song.scraft");
        let saved = e.execute("session.save_as", &json!({"path": path})).unwrap();
        assert!(saved["warning"].as_str().is_some_and(|s| s.contains("import.wav")), "{saved}");
        assert!(e.is_dirty() && e.recovered.is_some());
        assert_eq!(leftovers(&root), std::slice::from_ref(&left));
        let mut back = Engine::default();
        assert!(recover(&mut back, &left).unwrap().is_empty());
        assert_eq!(back.session().pool.get(back.session().sources[0].id).unwrap().buffer.channels[0][0], 0.5);
        drop(back);

        std::fs::remove_file(&wav).unwrap();
        std::fs::write(&wav, bytes).unwrap();
        let retried = e.execute("session.save", &json!({})).unwrap();
        assert!(retried["warning"].is_null(), "{retried}");
        assert!(!e.is_dirty() && e.recovered.is_none() && leftovers(&root).is_empty());
        std::fs::remove_file(wav).unwrap();
        assert_eq!(reopen(path.to_str().unwrap()).session().sources.len(), 2);
    }

    #[test]
    fn a_recovered_take_survives_an_explicit_copy_and_a_short_save_before_confirmation() {
        use crate::autosave::{Autosaver, leftovers, recover};
        let scratch = Scratch::new("recovered-take-copy");
        let root = scratch.0.join("Autosave");
        let writer = Autosaver::new(root.clone());
        writer.write(with_take(0.5).session_arc(), None, None);
        writer.flush().unwrap();
        drop(writer);
        let left = leftovers(&root).remove(0);
        let mut e = Engine::default();
        assert!(recover(&mut e, &left).unwrap().is_empty());
        let id = e.session().sources[0].id;
        assert!(soundcraft_mix::streamed(e.session().pool.get(id).unwrap()).is_none());
        let copy = scratch.0.join("Copy/Song.scraft");
        let copied = e.execute("session.save_copy", &serde_json::json!({"path": copy})).unwrap();
        assert_eq!(copied["audio_complete"], true);
        assert!(e.is_dirty() && e.recovered.is_some() && e.path.is_none());
        assert_eq!(leftovers(&root), std::slice::from_ref(&left));

        let song = scratch.0.join("Saved/Song.scraft");
        let name = song.to_str().unwrap();
        {
            let dir = scratch.0.join("Saved/Audio Files");
            let _truncate = crate::io::AfterAudio::set(move || {
                let path = std::fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
                let len = std::fs::metadata(&path).unwrap().len();
                std::fs::File::options().write(true).open(path).unwrap().set_len(len / 2).unwrap();
            });
            assert!(save_session(&mut e, name).is_err());
            assert!(!song.exists() && e.is_dirty() && e.recovered.is_some() && e.path.is_none());
            assert_eq!(leftovers(&root), std::slice::from_ref(&left));
        }
        save_session(&mut e, name).unwrap();
        assert!(leftovers(&root).is_empty());
        for saved in [name, copy.to_str().unwrap()] {
            let opened = reopen(saved);
            let s = opened.session();
            let audio = s.pool.get(s.sources[0].id).unwrap();
            assert_eq!(audio.buffer.channels[0], vec![0.5; 4_800]);
        }
    }

    #[test]
    fn recovery_keeps_the_original_stream_if_the_saved_copy_is_unreadable_or_short() {
        use crate::autosave::{Autosaver, leftovers, recover};
        use crate::file_access::{AutomationRoots, confine};
        let scratch = Scratch::new("recover-broken-copy");
        let root = scratch.0.join("Autosave");
        let writer = Autosaver::new(root.clone());
        writer.write(with_take(0.5).session_arc(), None, None);
        writer.flush().unwrap();
        drop(writer);
        let left = leftovers(&root).remove(0);
        let mut e = Engine::default();
        {
            let _threshold = StreamThreshold::set(1_000);
            assert!(recover(&mut e, &left).unwrap().is_empty());
        }
        let id = e.session().sources[0].id;
        let original = Arc::clone(e.session().pool.get(id).unwrap());
        assert!(soundcraft_mix::streamed(&original).is_some());
        for scope in [Some(AutomationRoots::local()), None] {
            for folder in ["Short", "Unreadable"] {
                let dir = scratch.0.join(if scope.is_some() { "Scoped" } else { "Local" }).join(folder);
                let dest = dir.join("Song.scraft");
                let audio_dir = dir.join("Audio Files");
                let _break_copy = crate::io::AfterAudio::set(move || {
                    let copy = std::fs::read_dir(&audio_dir).unwrap().next().unwrap().unwrap().path();
                    if folder == "Short" {
                        let len = std::fs::metadata(&copy).unwrap().len();
                        std::fs::File::options().write(true).open(copy).unwrap().set_len(len / 2).unwrap();
                    } else {
                        std::fs::write(copy, b"unreadable").unwrap();
                    }
                });
                assert!(confine(scope.as_ref(), || save_session(&mut e, dest.to_str().unwrap())).is_err());
                assert!(e.is_dirty() && e.recovered.is_some() && e.path.is_none());
                assert!(Arc::ptr_eq(&original, e.session().pool.get(id).unwrap()));
                assert_eq!(leftovers(&root), std::slice::from_ref(&left));
            }
        }
        drop(original);
        let retry = scratch.0.join("Retry/Song.scraft");
        save_session(&mut e, retry.to_str().unwrap()).unwrap();
        assert!(leftovers(&root).is_empty());
        assert_eq!(levels_at(retry.to_str().unwrap()), [0.5]);
    }

    #[test]
    fn saving_an_earlier_version_rejects_a_short_copy_and_keeps_the_whole_history() {
        use crate::autosave::{Autosaver, leftovers, recover};
        let scratch = Scratch::new("recover-earlier-short");
        let root = scratch.0.join("Autosave");
        let writer = Autosaver::new(root.clone());
        for level in [0.5, 0.25] {
            writer.write(with_take(level).session_arc(), None, None);
            writer.flush().unwrap();
        }
        drop(writer);
        let left = leftovers(&root).remove(0);
        let mut e = Engine::default();
        {
            let _threshold = StreamThreshold::set(1_000);
            assert!(recover(&mut e, &left.earlier()[0]).unwrap().is_empty());
        }
        let id = e.session().sources[0].id;
        let original = Arc::clone(e.session().pool.get(id).unwrap());
        assert!(soundcraft_mix::streamed(&original).is_some());
        let dest = scratch.0.join("Broken/Song.scraft");
        let audio_dir = scratch.0.join("Broken/Audio Files");
        {
            let _truncate = crate::io::AfterAudio::set(move || {
                let file = std::fs::read_dir(&audio_dir).unwrap().next().unwrap().unwrap().path();
                let len = std::fs::metadata(&file).unwrap().len();
                std::fs::File::options().write(true).open(file).unwrap().set_len(len / 2).unwrap();
            });
            assert!(e.execute("session.save_as", &json!({"path": dest})).is_err());
        }
        assert!(e.is_dirty() && e.path.is_none());
        assert!(Arc::ptr_eq(&original, e.session().pool.get(id).unwrap()));
        drop(original);
        let retry = scratch.0.join("Retry/Song.scraft");
        e.execute("session.save_as", &json!({"path": retry})).unwrap();
        assert_eq!(levels_at(retry.to_str().unwrap()), [0.5]);
        assert_eq!(leftovers(&root), [left]);
    }

    #[test]
    fn recovery_can_save_when_all_local_audio_is_offline_and_its_directory_is_gone() {
        use crate::autosave::{Autosaver, leftovers, recover};
        let scratch = Scratch::new("recover-absent-audio-directory");
        let root = scratch.0.join("Autosave");
        let path = scratch.0.join("Song.scraft");
        let name = path.to_str().unwrap();
        let mut e = with_take(0.5);
        save_session(&mut e, name).unwrap();
        e.session_mut().comments = "recovered edit".into();
        let writer = Autosaver::new(root.clone());
        writer.write(e.session_arc(), e.path.clone(), None);
        writer.flush().unwrap();
        drop(writer);
        let audio = scratch.0.join("Audio Files");
        let away = scratch.0.join("Offline");
        std::fs::rename(&audio, &away).unwrap();
        let left = leftovers(&root).remove(0);
        let mut back = Engine::default();
        assert_eq!(recover(&mut back, &left).unwrap().len(), 1);
        assert!(!back.session().pool.contains(back.session().sources[0].id));
        let (written, _) =
            save_with_confirmation(&mut back, name, |dir| std::fs::metadata(dir).map(|_| ()).map_err(|err| EngineError::Io(err.to_string())))
                .unwrap();
        assert_eq!(written, 0);
        assert!(!audio.exists() && left.dir.is_dir());
        std::fs::rename(away, audio).unwrap();
        assert_eq!(reopen(name).session().comments, "recovered edit");
        assert_eq!(levels_at(name), [0.5]);
    }

    #[test]
    fn recovery_survives_directory_sync_failures_and_retries_reused_audio() {
        use crate::autosave::{Autosaver, leftovers, recover};
        let scratch = Scratch::new("recover-directory-sync");
        let root = scratch.0.join("Autosave");
        let writer = Autosaver::new(root.clone());
        writer.write(with_take(0.5).session_arc(), None, None);
        writer.flush().unwrap();
        drop(writer);
        let mut e = Engine::default();
        let left = leftovers(&root).remove(0);
        recover(&mut e, &left).unwrap();
        let path = scratch.0.join("Song.scraft");
        let name = path.to_str().unwrap();
        let fail_audio = |dir: &Path| {
            if dir.ends_with("Audio Files") { Err(EngineError::Io("could not sync audio".into())) } else { Ok(()) }
        };
        let fail_project = |dir: &Path| {
            if dir.ends_with("Audio Files") { Ok(()) } else { Err(EngineError::Io("could not sync project".into())) }
        };
        for sync in [fail_audio as super::super::ConfirmDirectory, fail_audio, fail_project] {
            assert!(save_with_confirmation(&mut e, name, sync).is_err());
            assert!(e.is_dirty() && e.recovered.is_some());
            assert_eq!(leftovers(&root), std::slice::from_ref(&left));
        }
        assert!(path.is_file(), "the rename succeeded before its directory sync failed");
        save_session(&mut e, name).unwrap();
        assert!(e.recovered.is_none() && leftovers(&root).is_empty());
        assert!(open_session(&mut e, &path).unwrap().is_empty());
        assert!(!e.session().sources.is_empty());
    }

    #[test]
    fn saving_after_a_scoped_save_confirms_audio_even_when_no_files_need_copying() {
        use crate::autosave::{Autosaver, leftovers, recover};
        use crate::file_access::{AutomationRoots, confine};
        let scratch = Scratch::new("recover-existing-audio");
        let root = scratch.0.join("Autosave");
        let writer = Autosaver::new(root.clone());
        writer.write(with_take(0.5).session_arc(), None, None);
        writer.flush().unwrap();
        drop(writer);
        let mut e = Engine::default();
        recover(&mut e, &leftovers(&root)[0]).unwrap();
        let path = scratch.0.join("Song.scraft");
        let name = path.to_str().unwrap();
        confine(Some(&AutomationRoots::local()), || save_session(&mut e, name)).unwrap();
        assert!(!e.is_dirty() && e.recovered.is_some());
        assert!(
            save_with_confirmation(&mut e, name, |dir| {
                if dir.ends_with("Audio Files") { Err(EngineError::Io("audio sync failed".into())) } else { Ok(()) }
            })
            .is_err()
        );
        assert!(!leftovers(&root).is_empty() && e.recovered.is_some());
        // A later confirmation cannot trust a file just because the scoped
        // save created it. The complete take is still in memory.
        let wav = scratch.0.join(&e.session().sources[0].path);
        std::fs::write(&wav, b"changed after the scoped save").unwrap();
        save_session(&mut e, name).unwrap();
        assert!(leftovers(&root).is_empty());
        assert_eq!(levels_at(name), [0.5]);
        assert_eq!(std::fs::read(wav).unwrap(), b"changed after the scoped save");
    }

    #[test]
    fn confirming_a_scoped_save_rechecks_the_stream_before_retiring_recovery() {
        use crate::autosave::{Autosaver, leftovers, recover};
        use crate::file_access::{AutomationRoots, confine};
        for change in ["unchanged", "replaced", "truncated"] {
            let scratch = Scratch::new("recover-existing-stream");
            let root = scratch.0.join("Autosave");
            let writer = Autosaver::new(root.clone());
            writer.write(with_take(0.5).session_arc(), None, None);
            writer.flush().unwrap();
            drop(writer);
            let left = leftovers(&root).remove(0);
            let mut e = Engine::default();
            let path = scratch.0.join("Song.scraft");
            let name = path.to_str().unwrap();
            {
                let _threshold = StreamThreshold::set(1_000);
                recover(&mut e, &left).unwrap();
                confine(Some(&AutomationRoots::local()), || save_session(&mut e, name)).unwrap();
            }
            let source = &e.session().sources[0];
            let wav = scratch.0.join(&source.path);
            let stream = soundcraft_mix::streamed(e.session().pool.get(source.id).unwrap()).unwrap();
            assert!(crate::io::same_path(&wav, stream.path()));
            assert!(e.recovered.is_some());
            if change == "truncated" {
                // The handle itself has lost its tail. Only the checkpoint is complete.
                let len = std::fs::metadata(&wav).unwrap().len();
                std::fs::File::options().write(true).open(&wav).unwrap().set_len(len / 2).unwrap();
                assert!(save_session(&mut e, name).is_err());
                assert!(e.recovered.is_some());
                assert_eq!(leftovers(&root), [left]);
                continue;
            }
            let replacement = if change == "replaced" {
                // The open handle still has the original take. The new WAV at the
                // same name even matches the length and timestamp of that take.
                let modified = std::fs::metadata(&wav).unwrap().modified().unwrap();
                let mut bytes = std::fs::read(&wav).unwrap();
                bytes.last_chunk_mut::<4>().unwrap().copy_from_slice(&0.25_f32.to_le_bytes());
                std::fs::rename(&wav, scratch.0.join("Moved.wav")).unwrap();
                std::fs::write(&wav, &bytes).unwrap();
                std::fs::File::options().write(true).open(&wav).unwrap().set_modified(modified).unwrap();
                assert_eq!(std::fs::metadata(&wav).unwrap().modified().unwrap(), modified);
                Some(bytes)
            } else {
                None
            };
            let written = save_session(&mut e, name).unwrap();
            assert_eq!(written, usize::from(replacement.is_some()));
            assert!(leftovers(&root).is_empty());
            if let Some(bytes) = replacement {
                assert_eq!(std::fs::read(wav).unwrap(), bytes);
            }
            let opened = reopen(name);
            let session = opened.session();
            let audio = session.pool.get(session.sources[0].id).unwrap();
            assert_eq!(audio.buffer.channels[0], vec![0.5; 4_800]);
        }
    }

    #[test]
    fn pending_parent_confirmation_survives_recovery_and_restart() {
        use crate::autosave::{Autosaver, claim, leftovers, recover};
        let scratch = Scratch::new("recover-directory-restart");
        let root = scratch.0.join("Autosave");
        let writer = Autosaver::new(root.clone());
        writer.write(with_take(0.5).session_arc(), None, None);
        writer.flush().unwrap();
        drop(writer);
        let project = scratch.0.join("Existing/New/Nested/Song.scraft");
        std::fs::create_dir(scratch.0.join("Existing")).unwrap();
        let name = project.to_str().unwrap();
        let fail = |dir: &Path| {
            if dir.ends_with("Existing") { Err(EngineError::Io("parent sync failed".into())) } else { Ok(()) }
        };
        let mut e = Engine::default();
        for attempt in 0..3 {
            if attempt == 2 {
                e = Engine::default();
            }
            let left = leftovers(&root).remove(0);
            assert!(recover(&mut e, &left).unwrap().is_empty());
            assert!(save_with_confirmation(&mut e, name, fail).unwrap_err().to_string().contains("parent sync failed"));
            assert!(project.is_file() && e.is_dirty() && e.recovered.is_some());
            let fresh = Autosaver::new(scratch.0.join("Other"));
            fresh.write(e.session_arc(), None, None);
            fresh.flush().unwrap();
            assert!(!claim(&left).unwrap().retire_replaced(&mut e, Some(fresh.replacement())));
        }
        save_session(&mut e, name).unwrap();
        assert!(leftovers(&root).is_empty() && e.recovered.is_none());
        assert_eq!(levels_at(name), [0.5]);
    }

    #[test]
    fn pending_parent_confirmation_follows_a_fresh_replacement_autosave() {
        use crate::autosave::{Autosaver, claim, leftovers, recover};
        let scratch = Scratch::new("recover-directory-replacement");
        let root = scratch.0.join("Autosave");
        let first = Autosaver::new(root.clone());
        first.write(with_take(0.5).session_arc(), None, None);
        first.flush().unwrap();
        drop(first);
        let mut e = Engine::default();
        let left = leftovers(&root).remove(0);
        assert!(recover(&mut e, &left).unwrap().is_empty());
        let replacement = Autosaver::new(root.clone());
        replacement.write(e.session_arc(), None, None);
        replacement.flush().unwrap();
        assert!(claim(&left).unwrap().retire_replaced(&mut e, Some(replacement.replacement())));
        let parent = scratch.0.join("Existing");
        std::fs::create_dir(&parent).unwrap();
        let project = parent.join("New/Song.scraft");
        let name = project.to_str().unwrap();
        let fail = |dir: &Path| {
            if dir.ends_with("Existing") { Err(EngineError::Io("parent sync failed".into())) } else { Ok(()) }
        };
        assert!(save_with_confirmation(&mut e, name, fail).unwrap_err().to_string().contains("parent sync failed"));
        drop(replacement);
        let mut back = Engine::default();
        assert!(recover(&mut back, &leftovers(&root).remove(0)).unwrap().is_empty());
        assert!(save_with_confirmation(&mut back, name, fail).unwrap_err().to_string().contains("parent sync failed"));
        save_session(&mut back, name).unwrap();
        assert!(leftovers(&root).is_empty());
        assert_eq!(levels_at(name), [0.5]);
    }

    #[test]
    fn a_retry_after_an_unrecorded_save_still_confirms_each_new_directory() {
        use crate::autosave::{Autosaver, claim, leftovers, recover};
        let scratch = Scratch::new("recover-directory-unrecorded");
        let root = scratch.0.join("Autosave");
        let writer = Autosaver::new(root.clone());
        writer.write(with_take(0.5).session_arc(), None, None);
        writer.flush().unwrap();
        drop(writer);
        let left = leftovers(&root).remove(0);
        let mut e = Engine::default();
        recover(&mut e, &left).unwrap();
        let parent = scratch.0.join("Existing");
        std::fs::create_dir(&parent).unwrap();
        let project = parent.join("Created/Nested/Song.scraft");
        let name = project.to_str().unwrap();
        // A held checkpoint cannot record either new directory. Fail the
        // first sync, then restart with both folders present.
        let held = claim(&left).unwrap();
        let fail = |dir: &Path| {
            if dir.ends_with("Created") { Err(EngineError::Io("inner sync failed".into())) } else { Ok(()) }
        };
        assert!(save_with_confirmation(&mut e, name, fail).unwrap_err().to_string().contains("inner sync failed"));
        assert!(project.is_file() && e.is_dirty() && e.recovered.is_some());
        drop(held);
        drop(e);
        let mut e = Engine::default();
        recover(&mut e, &leftovers(&root).remove(0)).unwrap();
        assert!(save_with_confirmation(&mut e, name, fail).unwrap_err().to_string().contains("inner sync failed"));
        let fail = |dir: &Path| {
            if dir.ends_with("Existing") { Err(EngineError::Io("outer sync failed".into())) } else { Ok(()) }
        };
        assert!(save_with_confirmation(&mut e, name, fail).unwrap_err().to_string().contains("outer sync failed"));
        assert!(e.is_dirty() && !leftovers(&root).is_empty());
        drop(e);
        let mut e = Engine::default();
        recover(&mut e, &leftovers(&root).remove(0)).unwrap();
        assert!(save_with_confirmation(&mut e, name, fail).unwrap_err().to_string().contains("outer sync failed"));
        assert!(e.is_dirty() && !leftovers(&root).is_empty());
        save_session(&mut e, name).unwrap();
        assert!(leftovers(&root).is_empty() && e.recovered.is_none());
        assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 1);
        assert_eq!(std::fs::read_dir(parent.join("Created")).unwrap().count(), 1);
        assert_eq!(levels_at(name), [0.5]);
    }

    #[test]
    fn failed_parent_confirmation_keeps_both_the_written_audio_and_the_recovery_copy() {
        use crate::autosave::{Autosaver, claim, leftovers, recover};
        let scratch = Scratch::new("recover-directory-no-sync");
        let root = scratch.0.join("Autosave");
        let writer = Autosaver::new(root.clone());
        writer.write(with_take(0.5).session_arc(), None, None);
        writer.flush().unwrap();
        drop(writer);
        let left = leftovers(&root).remove(0);
        let mut e = Engine::default();
        recover(&mut e, &left).unwrap();
        let held = claim(&left).unwrap();
        let parent = scratch.0.join("Existing");
        std::fs::create_dir(&parent).unwrap();
        let project = parent.join("Created/Song.scraft");
        let name = project.to_str().unwrap();
        // This parent accepts new entries but cannot be synced, before or after writing the session.
        let fail = |dir: &Path| {
            if dir.ends_with("Existing") { Err(EngineError::Io("cannot confirm parent".into())) } else { Ok(()) }
        };
        assert!(save_with_confirmation(&mut e, name, fail).unwrap_err().to_string().contains("cannot confirm parent"));
        assert!(e.is_dirty() && e.recovered.is_some());
        assert_eq!(levels_at(name), [0.5]);
        drop(held);
        drop(e);
        let mut back = Engine::default();
        assert!(recover(&mut back, &leftovers(&root).remove(0)).unwrap().is_empty());
        save_session(&mut back, name).unwrap();
        assert_eq!(levels_at(name), [0.5]);
        assert!(leftovers(&root).is_empty() && back.recovered.is_none());
    }

    #[test]
    fn a_replaced_destination_note_still_requires_confirmation_and_survives_cleanup() {
        use crate::autosave::{Autosaver, claim, leftovers, recover};
        let scratch = Scratch::new("recover-directory-changed-note");
        let root = scratch.0.join("Autosave");
        let writer = Autosaver::new(root.clone());
        writer.write(with_take(0.5).session_arc(), None, None);
        writer.flush().unwrap();
        drop(writer);
        let left = leftovers(&root).remove(0);
        let mut e = Engine::default();
        recover(&mut e, &left).unwrap();
        let parent = scratch.0.join("Existing");
        std::fs::create_dir(&parent).unwrap();
        let dest = parent.join("Created/Song.scraft");
        let held = claim(&left).unwrap();
        let fail = |dir: &Path| {
            if dir.ends_with("Existing") { Err(EngineError::Io("parent still unavailable".into())) } else { Ok(()) }
        };
        assert!(save_with_confirmation(&mut e, dest.to_str().unwrap(), fail).is_err());
        drop(held);
        drop(e);
        let path = std::fs::read_dir(&parent).unwrap().map(|f| f.unwrap().path()).find(|p| p.is_file()).unwrap();
        let mut replacement = std::fs::read(&path).unwrap();
        replacement[0] ^= 1;
        std::fs::write(&path, &replacement).unwrap();
        let mut e = Engine::default();
        recover(&mut e, &leftovers(&root).remove(0)).unwrap();
        assert!(save_with_confirmation(&mut e, dest.to_str().unwrap(), fail).is_err());
        assert!(e.is_dirty() && !leftovers(&root).is_empty());
        save_session(&mut e, dest.to_str().unwrap()).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), replacement);
        assert!(leftovers(&root).is_empty());
        assert_eq!(levels_at(dest.to_str().unwrap()), [0.5]);
    }

    #[test]
    fn only_new_project_directories_need_their_parent_confirmed_even_on_retry() {
        use crate::autosave::{Autosaver, leftovers, recover};
        let scratch = Scratch::new("recover-existing-parent");
        let root = scratch.0.join("Autosave");
        let writer = Autosaver::new(root.clone());
        writer.write(Engine::default().session_arc(), None, None);
        writer.flush().unwrap();
        drop(writer);
        let mut e = Engine::default();
        recover(&mut e, &leftovers(&root)[0]).unwrap();
        let parent = scratch.0.join("Existing");
        std::fs::create_dir_all(parent.join("There")).unwrap();
        let fail_parent = |dir: &Path| {
            if dir.ends_with("Existing") { Err(EngineError::Io("parent sync failed".into())) } else { Ok(()) }
        };
        let new = parent.join("Created/Nested/Song.scraft");
        for _ in 0..2 {
            assert!(save_with_confirmation(&mut e, new.to_str().unwrap(), fail_parent).is_err());
            assert!(new.is_file() && !leftovers(&root).is_empty());
        }
        let existing = parent.join("There/Song.scraft");
        save_with_confirmation(&mut e, existing.to_str().unwrap(), fail_parent).unwrap();
        assert!(existing.is_file() && leftovers(&root).is_empty());
    }

    #[test]
    fn saving_or_copying_into_an_active_checkpoint_is_refused_before_writing_audio() {
        use crate::autosave::Autosaver;
        let scratch = Scratch::new("active-checkpoint");
        let root = scratch.0.join("Autosave");
        let writer = Autosaver::new(root.clone());
        writer.write(Engine::default().session_arc(), None, None);
        writer.flush().unwrap();
        let working = std::fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        let checkpoint = working.join("version-0000000000000001");
        assert!(checkpoint.is_dir());
        let target = checkpoint.join("New Project");
        let path = target.join("Edited.scraft");
        let mut e = with_take(0.25);
        assert!(save_session(&mut e, path.to_str().unwrap()).is_err());
        assert!(save_session_copy(&mut e, path.to_str().unwrap()).is_err());
        assert!(!target.exists());
        save_session(&mut e, scratch.0.join("Outside.scraft").to_str().unwrap()).unwrap();
    }

    #[test]
    fn a_write_root_inside_a_checkpoint_does_not_hide_its_active_writer() {
        use crate::autosave::Autosaver;
        use crate::file_access::{AutomationRoots, confine};
        let scratch = Scratch::new("active-checkpoint-scope");
        let root = scratch.0.join("Autosave");
        let writer = Autosaver::new(root.clone());
        writer.write(Engine::default().session_arc(), None, None);
        writer.flush().unwrap();
        let working = std::fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        let checkpoint = working.join("version-0000000000000001");
        let project = scratch.0.join("Project");
        std::fs::create_dir(&project).unwrap();
        let roots = AutomationRoots::new(&[], &[&checkpoint, &project]).unwrap().unwrap();
        let nested = checkpoint.join("New/Song.scraft");
        let normal = project.join("New/Song.scraft");
        confine(Some(&roots), || {
            let mut e = with_take(0.25);
            assert!(crate::file_access::check_write(&nested).is_ok());
            assert!(crate::file_access::check_write(working.join(crate::autosave::LOCK)).is_err());
            assert!(save_session(&mut e, nested.to_str().unwrap()).is_err());
            assert!(save_session_copy(&mut e, nested.to_str().unwrap()).is_err());
            save_session(&mut e, normal.to_str().unwrap()).unwrap();
        });
        assert!(!checkpoint.join("New").exists() && normal.is_file());
        let resolved = checkpoint.canonicalize().unwrap();
        assert!(crate::autosave::inside_active_folder(&resolved));
        drop(writer);
        assert!(!crate::autosave::inside_active_folder(&resolved));
    }

    #[cfg(unix)]
    #[test]
    fn recovery_confirms_new_folders_when_retrying_without_the_original_link() {
        use crate::autosave::{Autosaver, leftovers, recover};
        let scratch = Scratch::new("recover-directory-link");
        let root = scratch.0.join("Autosave");
        let writer = Autosaver::new(root.clone());
        writer.write(Engine::default().session_arc(), None, None);
        writer.flush().unwrap();
        drop(writer);
        let mut e = Engine::default();
        recover(&mut e, &leftovers(&root)[0]).unwrap();
        let real = scratch.0.join("Actual");
        let alias = scratch.0.join("Alias");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        let fail = |dir: &Path| {
            if dir.ends_with("Actual") { Err(EngineError::Io("parent sync failed".into())) } else { Ok(()) }
        };
        let name = "New/Song.scraft";
        assert!(save_with_confirmation(&mut e, alias.join(name).to_str().unwrap(), fail).is_err());
        std::fs::remove_file(alias).unwrap();
        assert!(save_with_confirmation(&mut e, real.join(name).to_str().unwrap(), fail).is_err());
        assert!(e.is_dirty() && !leftovers(&root).is_empty());
        save_session(&mut e, real.join(name).to_str().unwrap()).unwrap();
        assert!(leftovers(&root).is_empty());
    }

    #[test]
    fn retrying_a_recovered_save_after_folder_sync_fails_is_not_refused() {
        use crate::autosave::{Autosaver, leftovers, recover};
        std::thread_local! {
            static FAIL_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
        }
        fn fail_folder_once(dir: &Path) -> Result<()> {
            let hit = FAIL_DIR.with(|slot| {
                let mut target = slot.borrow_mut();
                if target.as_deref() == Some(dir) {
                    *target = None;
                    true
                } else {
                    false
                }
            });
            if hit { Err(EngineError::Io("folder sync failed".into())) } else { Ok(()) }
        }
        let scratch = Scratch::new("recover-folder-sync-retry");
        let dir = scratch.0.join("Project");
        std::fs::create_dir_all(&dir).unwrap();
        let song = dir.join("Song.scraft");
        let other = dir.join("Other.scraft");
        let mut original = Engine::default();
        original.execute("track.new", &json!({"count": 1, "format": "mono", "name": "Kick"})).unwrap();
        save_session(&mut original, song.to_str().unwrap()).unwrap();
        // The autosave can get the same file time, which recovery counts as saved since.
        let earlier = std::time::SystemTime::now() - std::time::Duration::from_secs(1);
        std::fs::File::options().write(true).open(&song).unwrap().set_modified(earlier).unwrap();

        let root = scratch.0.join("Autosave");
        let writer = Autosaver::new(root.clone());
        original.execute("track.new", &json!({"count": 1, "format": "mono", "name": "Bass"})).unwrap();
        writer.write(original.session_arc(), Some(song.to_string_lossy().into_owned()), None);
        writer.flush().unwrap();
        drop(writer);

        let mut e = Engine::default();
        recover(&mut e, &leftovers(&root)[0]).unwrap();
        let before = e.file_seen;
        assert!(before.is_some());

        // A failed Save As to another file must leave the session's own fingerprint unchanged.
        FAIL_DIR.with(|slot| *slot.borrow_mut() = Some(dir.clone()));
        assert!(save_with_confirmation(&mut e, other.to_str().unwrap(), fail_folder_once).is_err());
        assert!(FAIL_DIR.with(|slot| slot.borrow().is_none()), "folder sync failure fired");
        assert_eq!(e.file_seen, before);

        // Failing the folder sync after renaming the session's own file still records the new fingerprint.
        FAIL_DIR.with(|slot| *slot.borrow_mut() = Some(dir.clone()));
        assert!(save_with_confirmation(&mut e, song.to_str().unwrap(), fail_folder_once).is_err());
        assert!(FAIL_DIR.with(|slot| slot.borrow().is_none()), "folder sync failure fired");
        assert_ne!(e.file_seen, before);
        assert_eq!(e.file_seen, held_by(&song));

        e.execute("session.save", &json!({})).unwrap();
        assert!(leftovers(&root).is_empty());
    }

    #[test]
    fn recovering_an_unreadable_file_still_refuses_a_file_written_outside() {
        use crate::autosave::{Autosaver, leftovers, recover};
        let scratch = Scratch::new("recover-unreadable-file-outside");
        let dir = scratch.0.join("Project");
        std::fs::create_dir_all(&dir).unwrap();
        let song = dir.join("Song.scraft");
        let mut original = Engine::default();
        original.execute("track.new", &json!({"count": 1, "format": "mono", "name": "Kick"})).unwrap();
        save_session(&mut original, song.to_str().unwrap()).unwrap();

        std::thread::sleep(std::time::Duration::from_millis(20));
        let root = scratch.0.join("Autosave");
        let writer = Autosaver::new(root.clone());
        original.execute("track.new", &json!({"count": 1, "format": "mono", "name": "Bass"})).unwrap();
        writer.write(original.session_arc(), Some(song.to_string_lossy().into_owned()), None);
        writer.flush().unwrap();
        drop(writer);

        let left = leftovers(&root).remove(0);
        let mut e = Engine::default();
        recover(&mut e, &left).unwrap();
        assert!(e.path.is_some());
        // No fingerprint, as when the file is there but can't be read while recovering.
        e.file_seen = None;

        std::fs::write(&song, b"written outside").unwrap();
        let refused = e.execute("session.save", &json!({})).unwrap_err().to_string();
        assert!(refused.contains("changed outside this session"), "{refused}");
        assert_eq!(std::fs::read(&song).unwrap(), b"written outside");

        // If the file is gone, saving goes ahead without asking.
        std::fs::remove_file(&song).unwrap();
        e.execute("session.save", &json!({})).unwrap();
    }

    fn with_take(level: f32) -> Engine {
        let mut e = Engine::default();
        let s = e.session_mut();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let src = add_source(s, "Audio 1_02", AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 4_800]] }, None, FileFormat::Wav);
        let id = s.new_clip_id();
        crate::edit::place_clip(s, t, Clip::audio(id, "Audio 1_02", src, 0, 0, 4_800));
        e
    }

    fn reopen(path: &str) -> Engine {
        let mut r = Engine::default();
        assert_eq!(open_session(&mut r, path).unwrap(), Vec::<String>::new());
        r
    }

    /// The session's folder is moved away while the session is open, so Save writes all its audio
    /// again, and the names are given out afresh. Undo then goes back to sessions that name the files
    /// as they were before.
    #[test]
    fn undo_past_a_save_into_a_moved_folder_keeps_each_clips_audio() {
        let dir = Scratch::new("moved-undo");
        let path = dir.0.join("Song/Song.scraft").to_string_lossy().into_owned();
        let import = |e: &mut Engine, level: f32| {
            let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 4_800]] };
            let file = dir.0.join(format!("{level}/Vox.wav"));
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let options = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32);
            std::fs::write(&file, craft_audio::encode(&audio, &options).unwrap()).unwrap();
            e.execute("file.import_audio", &json!({"path": file})).unwrap()["imported"][0]["track"].clone()
        };
        let levels = |e: &Engine| -> Vec<Option<f32>> {
            let s = e.session();
            let clips = s.tracks.iter().flat_map(|t| t.clips());
            clips.map(|c| Some(s.pool.get(c.source()?)?.buffer.channels[0][0])).collect()
        };
        let mut e = Engine::default();
        let first = import(&mut e, 0.25);
        let source = e.session().sources[0].id;
        import(&mut e, 0.5);
        save_session(&mut e, &path).unwrap();
        // The first file leaves the session, so its name is free once the folder is gone.
        e.execute("track.delete", &json!({"tracks": [first]})).unwrap();
        e.execute("clip.clear", &json!({"sources": [source.0], "with_clips": true})).unwrap();
        std::fs::rename(dir.0.join("Song"), dir.0.join("Moved")).unwrap();
        save_session(&mut e, &path).unwrap();
        assert!(e.undo() && e.undo());
        assert_eq!(levels(&e), [Some(0.25), Some(0.5)]);
        save_session(&mut e, &path).unwrap();
        assert_eq!(levels(&reopen(&path)), [Some(0.25), Some(0.5)]);
    }

    /// Two sources can share one file: neither has its audio written again after an Undo while the
    /// file is there, also when the other one, or the source itself, has left the session.
    #[test]
    fn undo_past_a_save_leaves_a_file_that_sources_share_alone() {
        let dir = Scratch::new("shared-undo");
        let path = dir.0.join("Song/Song.scraft").to_string_lossy().into_owned();
        let mut e = Engine::default();
        let s = e.session_mut();
        for _ in 0..2 {
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 4_800]] };
            let src = add_source(s, "Vox", audio, None, FileFormat::Wav);
            let id = s.new_clip_id();
            crate::edit::place_clip(s, t, Clip::audio(id, "Vox", src, 0, 0, 4_800));
        }
        save_session(&mut e, &path).unwrap();
        let mut e = reopen(&path);
        let paths: Vec<_> = e.session().sources.iter().map(|src| src.path.clone()).collect();
        assert_eq!(paths[0], paths[1], "one file for both");
        let track = e.session().tracks[0].id.0;
        let ids: Vec<_> = e.session().sources.iter().map(|src| src.id.0).collect();
        let unsaved = |e: &Engine| e.session().sources.iter().filter(|src| src.unsaved).count();
        e.execute("mix.volume", &json!({"track": track, "db": -3.0})).unwrap();
        save_session(&mut e, &path).unwrap();
        assert!(e.undo());
        assert_eq!(unsaved(&e), 0, "both are still in the saved session");
        e.execute("track.delete", &json!({"tracks": [track]})).unwrap();
        e.execute("clip.clear", &json!({"sources": [ids[0]], "with_clips": true})).unwrap();
        assert_eq!(e.session().sources.len(), 1);
        save_session(&mut e, &path).unwrap();
        assert!(e.undo() && e.undo());
        assert_eq!((e.session().sources.len(), unsaved(&e)), (2, 0), "the one that left has the same audio");
    }

    /// A take names its file by its full path until the next save.
    #[test]
    fn a_take_brought_back_after_a_save_into_a_moved_folder_keeps_its_audio() {
        let dir = Scratch::new("moved-take");
        let path = dir.0.join("Song/Song.scraft").to_string_lossy().into_owned();
        let mut e = Engine::default();
        let track = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [track], "value": true})).unwrap();
        save_session(&mut e, &path).unwrap();
        // What Record and Stop do: a take file beside the session, placed as a clip.
        let record = |e: &mut Engine, level: f32| {
            let (track, _, file) = crate::io::plan_takes(e, &dir.0, 2).unwrap().remove(0);
            let mut bytes = craft_audio::wav_float_header(48_000, 1, 4_800).unwrap();
            bytes.extend([level.to_le_bytes(); 4_800].as_flattened());
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, bytes).unwrap();
            crate::io::add_recording(e, 0, vec![(track, file)], None);
        };
        record(&mut e, 0.25);
        let first = e.session().sources[0].id;
        e.execute("clip.clear", &json!({"sources": [first.0], "with_clips": true})).unwrap();
        std::fs::rename(dir.0.join("Song"), dir.0.join("Moved")).unwrap();
        record(&mut e, 0.5);
        save_session(&mut e, &path).unwrap();
        assert!(e.undo() && e.undo());
        let level = |e: &Engine| e.session().pool.get(first).unwrap().buffer.channels[0][0];
        assert_eq!(level(&e), 0.25, "before saving");
        save_session(&mut e, &path).unwrap();
        assert_eq!(level(&reopen(&path)), 0.25, "opened again");
    }

    /// The session's drive is away for a Save, which writes nothing. Once it is back, the clip's file is
    /// there as before, and the next save works.
    #[test]
    fn a_save_works_again_once_the_sessions_drive_is_back() {
        let dir = Scratch::new("drive-away");
        let (drive, away) = (dir.0.join("Drive"), dir.0.join("Away"));
        let path = drive.join("Song/Song.scraft").to_string_lossy().into_owned();
        let mut e = with_take(0.5);
        save_session(&mut e, &path).unwrap();
        e.execute("mix.volume", &json!({"track": e.session().tracks[0].id.0, "db": -3.0})).unwrap();
        std::fs::rename(&drive, &away).unwrap();
        // Nothing can be written where the drive was.
        std::fs::write(&drive, "").unwrap();
        assert!(save_session(&mut e, &path).is_err());
        std::fs::remove_file(&drive).unwrap();
        std::fs::rename(&away, &drive).unwrap();
        let unsaved = |e: &Engine| e.session().sources.iter().any(|src| src.unsaved);
        assert!(!unsaved(&e), "its file is back, and nothing took its name");
        assert_eq!(save_session(&mut e, &path).unwrap(), 0, "no audio is written again");
        assert!(e.undo());
        assert!(!unsaved(&e), "nor after an Undo");
    }

    /// A save that fails after it wrote audio leaves the file there, under a name an Undo can bring back.
    #[test]
    fn undo_past_a_failed_save_into_a_moved_folder_keeps_each_clips_audio() {
        // On a disk that ignores case, the second pair of names is one file too.
        for (n, names) in [["Vox", "Vox"], ["vox", "Vox"]].into_iter().enumerate() {
            undo_past_a_failed_save(&format!("moved-failed-{n}"), names);
        }
    }

    fn undo_past_a_failed_save(folder: &str, names: [&str; 2]) {
        let dir = Scratch::new(folder);
        let path = dir.0.join("Song/Song.scraft").to_string_lossy().into_owned();
        let mut e = Engine::default();
        let (first, second) = (add_clip(&mut e, names[0], 0.25), add_clip(&mut e, names[1], 0.5));
        save_session(&mut e, &path).unwrap();
        remove_clip(&mut e, first);
        std::fs::rename(dir.0.join("Song"), dir.0.join("Moved")).unwrap();
        // A folder in the way of the session file: the second clip's audio is written, the session isn't.
        std::fs::create_dir_all(&path).unwrap();
        assert!(save_session(&mut e, &path).is_err());
        assert!(dir.0.join("Song/Audio Files/Vox.wav").is_file(), "the name the first clip's file had");
        std::fs::remove_dir(&path).unwrap();
        remove_clip(&mut e, second);
        save_session(&mut e, &path).unwrap();
        while e.undo() {}
        save_session(&mut e, &path).unwrap();
        assert_eq!(saved_levels(&path), [0.25, 0.5], "{names:?}");
    }

    /// Save Copy In next to the open session gives the copy's audio the names of files that are gone.
    #[test]
    fn a_copy_saved_where_the_moved_session_was_leaves_each_clip_its_audio() {
        // Undo can come right after the copy, or after the session was saved again.
        for (copied, saved_first) in [(true, true), (true, false), (false, true), (false, false)] {
            let dir = Scratch::new(&format!("moved-copy-{copied}-{saved_first}"));
            let path = dir.0.join("Song/Song.scraft").to_string_lossy().into_owned();
            let mut e = Engine::default();
            let first = add_clip(&mut e, "Vox", 0.25);
            add_clip(&mut e, "Vox", 0.5);
            add_clip(&mut e, "Vox", 0.75);
            save_session(&mut e, &path).unwrap();
            remove_clip(&mut e, first);
            save_session(&mut e, &path).unwrap();
            std::fs::rename(dir.0.join("Song"), dir.0.join("Moved")).unwrap();
            let copy = dir.0.join("Song/Copy.scraft");
            if !copied {
                // A folder in the way of the session file: the audio is written, the copy isn't.
                std::fs::create_dir_all(&copy).unwrap();
            }
            let copy = copy.to_string_lossy().into_owned();
            assert_eq!(e.execute("session.save_copy", &json!({"path": copy, "replace": true})).is_ok(), copied);
            if saved_first {
                save_session(&mut e, &path).unwrap();
                assert_eq!(saved_levels(&path), [0.5, 0.75], "copied: {copied}");
            }
            if copied {
                assert_eq!(saved_levels(&copy), [0.5, 0.75], "the copy keeps its own files");
            }
            while e.undo() {}
            save_session(&mut e, &path).unwrap();
            assert_eq!(saved_levels(&path), [0.25, 0.5, 0.75], "after Undo, copied: {copied}, saved first: {saved_first}");
        }
    }

    /// A clip `name` of one level on a track of its own: the ids of the track and of the audio.
    fn add_clip(e: &mut Engine, name: &str, level: f32) -> (u64, u64) {
        let s = e.session_mut();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 4_800]] };
        let src = add_source(s, name, audio, None, FileFormat::Wav);
        let id = s.new_clip_id();
        crate::edit::place_clip(s, t, Clip::audio(id, name, src, 0, 0, 4_800));
        (t.0, src.0)
    }

    fn remove_clip(e: &mut Engine, (track, source): (u64, u64)) {
        e.execute("track.delete", &json!({"tracks": [track]})).unwrap();
        e.execute("clip.clear", &json!({"sources": [source], "with_clips": true})).unwrap();
    }

    /// The level of each clip of the session saved at `path`.
    fn saved_levels(path: &str) -> Vec<f32> {
        let s = reopen(path);
        let clips = s.session().tracks.iter().flat_map(|t| t.clips());
        clips.map(|c| s.session().pool.get(c.source().unwrap()).unwrap().buffer.channels[0][0]).collect()
    }

    /// An import whose original is gone is saved as a link to it: the save made no file for that one.
    #[test]
    fn a_save_does_not_count_a_linked_import_as_a_file_it_made() {
        let dir = Scratch::new("linked-not-made");
        let _threshold = StreamThreshold::set(1_000);
        let mut e = Engine::default();
        for name in ["gone", "here"] {
            let wav = dir.0.join(format!("{name}.wav"));
            let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 60_000]] };
            std::fs::write(&wav, craft_audio::encode(&audio, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()).unwrap();
            e.execute("file.import_audio", &json!({"path": wav.to_string_lossy()})).unwrap();
        }
        std::fs::write(dir.0.join("gone.wav"), b"gone").unwrap();
        let path = dir.0.join("Song/Song.scraft").to_string_lossy().into_owned();
        let (mut given, mut left_out) = (NewFiles::new(), LeftOut::default());
        write_session(e.session(), &path, false, &mut given, Some(&mut left_out), None, None).unwrap();
        assert_eq!(left_out.links.len(), 1);
        assert_eq!(given.keys().collect::<Vec<_>>(), ["Audio Files/here.wav"]);
        assert!(given.values().all(|new| new.whole));
    }

    /// The folder is moved away after the first of two same-named imports is written: the name it had is free in the
    /// folder made again, and the second import must not be given it.
    #[test]
    fn two_long_imports_of_one_name_keep_their_own_files_when_the_folder_is_moved_mid_save() {
        let dir = Scratch::new("moved-mid-save");
        let _threshold = StreamThreshold::set(1_000);
        let mut e = Engine::default();
        for (folder, level) in [("a", 0.25), ("b", 0.5)] {
            std::fs::create_dir_all(dir.0.join(folder)).unwrap();
            let wav = dir.0.join(folder).join("long.wav");
            let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 60_000]] };
            std::fs::write(&wav, craft_audio::encode(&audio, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()).unwrap();
            e.execute("file.import_audio", &json!({"path": wav.to_string_lossy()})).unwrap();
        }
        let path = dir.0.join("Song/Song.scraft").to_string_lossy().into_owned();
        let audio_files = dir.0.join("Song/Audio Files");
        let away = dir.0.join("Song/Away");
        let _moved = crate::io::AfterAudio::set({
            let (from, to) = (audio_files.clone(), away.clone());
            move || {
                if !to.exists() {
                    std::fs::rename(&from, &to).unwrap();
                }
            }
        });
        let (mut given, mut left_out) = (NewFiles::new(), LeftOut::default());
        let (saved, ..) = write_session(e.session(), &path, false, &mut given, Some(&mut left_out), None, None).unwrap();
        let paths: Vec<_> = saved.sources.iter().map(|src| src.path.clone()).collect();
        assert_eq!(paths.len(), 2);
        assert_ne!(paths[0], paths[1], "each import has a file of its own");
        assert!(audio_files.join(paths[1].trim_start_matches("Audio Files/")).is_file());
    }

    /// Two takes in the undo history name one file, and the saved session has neither of them.
    #[test]
    fn two_takes_that_name_one_file_keep_their_own_audio() {
        for (tag, save_between) in [("moved-takes-saved", true), ("moved-takes-unsaved", false)] {
            let dir = Scratch::new(tag);
            let path = dir.0.join("Song/Song.scraft").to_string_lossy().into_owned();
            let mut e = Engine::default();
            let track = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap();
            e.execute("mix.record_arm", &json!({"tracks": [track], "value": true})).unwrap();
            save_session(&mut e, &path).unwrap();
            let record = |e: &mut Engine, level: f32| {
                let (track, _, file) = crate::io::plan_takes(e, &dir.0, 2).unwrap().remove(0);
                let mut bytes = craft_audio::wav_float_header(48_000, 1, 4_800).unwrap();
                bytes.extend([level.to_le_bytes(); 4_800].as_flattened());
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(&file, bytes).unwrap();
                crate::io::add_recording(e, 0, vec![(track, file)], None);
            };
            record(&mut e, 0.25);
            let first = e.session().sources[0].id;
            e.execute("clip.clear", &json!({"sources": [first.0], "with_clips": true})).unwrap();
            std::fs::rename(dir.0.join("Song"), dir.0.join("Moved")).unwrap();
            record(&mut e, 0.5);
            assert!(e.undo());
            if save_between {
                save_session(&mut e, &path).unwrap();
            }
            assert!(e.undo());
            save_session(&mut e, &path).unwrap();
            let level = |e: &Engine| e.session().pool.get(first).unwrap().buffer.channels[0][0];
            assert_eq!(level(&e), 0.25, "before saving ({tag})");
            assert_eq!(level(&reopen(&path)), 0.25, "opened again ({tag})");
        }
    }

    /// Three clips named "Vox" saved in `Song`, the first one deleted and the folder then moved away: the
    /// next save gives the names of the last two one down.
    fn moved_away(dir: &Scratch, names: [&str; 3]) -> (Engine, String) {
        let path = dir.0.join("Song/Song.scraft").to_string_lossy().into_owned();
        let mut e = Engine::default();
        let mut ids = Vec::new();
        for (name, level) in names.into_iter().zip([0.25, 0.5, 0.75]) {
            let s = e.session_mut();
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 4_800]] };
            let src = add_source(s, name, audio, None, FileFormat::Wav);
            let id = s.new_clip_id();
            crate::edit::place_clip(s, t, Clip::audio(id, name, src, 0, 0, 4_800));
            ids.push((t.0, src.0));
        }
        save_session(&mut e, &path).unwrap();
        e.execute("track.delete", &json!({"tracks": [ids[0].0]})).unwrap();
        e.execute("clip.clear", &json!({"sources": [ids[0].1], "with_clips": true})).unwrap();
        save_session(&mut e, &path).unwrap();
        std::fs::rename(dir.0.join("Song"), dir.0.join("Moved")).unwrap();
        (e, path)
    }

    fn levels_at(path: &str) -> Vec<f32> {
        let s = reopen(path);
        let clips = s.session().tracks.iter().flat_map(|t| t.clips());
        clips.map(|c| s.session().pool.get(c.source().unwrap()).unwrap().buffer.channels[0][0]).collect()
    }

    /// A command that fails puts the document back, and the marks of the failed save have to outlast that.
    #[test]
    fn the_save_command_repeated_after_it_failed_keeps_each_clips_audio() {
        for command in ["session.save", "session.save_as"] {
            let dir = Scratch::new(&format!("failed-{command}"));
            let (mut e, path) = moved_away(&dir, ["Vox"; 3]);
            let params = json!({"path": path, "overwrite": true});
            // A folder in the way of the session file: the audio is written, the session isn't.
            std::fs::create_dir_all(&path).unwrap();
            assert!(e.execute(command, &params).is_err());
            std::fs::remove_dir(&path).unwrap();
            e.execute(command, &params).unwrap();
            assert_eq!(levels_at(&path), [0.5, 0.75], "{command}");
            while e.undo() {}
            e.execute(command, &params).unwrap();
            assert_eq!(levels_at(&path), [0.25, 0.5, 0.75], "{command} after Undo");
        }
    }

    /// The disk goes away in the middle of a file, which stays there under another clip's name.
    #[test]
    fn a_file_left_by_a_disk_that_went_away_is_not_taken_for_a_clips_audio() {
        for streamed in [false, true] {
            let dir = Scratch::new(&format!("disk-goes-{streamed}"));
            let (mut e, path) = moved_away(&dir, ["Vox"; 3]);
            if streamed {
                // The clip written first plays from disk.
                let _threshold = StreamThreshold::set(1);
                let audio = stream_file(&dir.0.join("Moved/Audio Files/Vox_01.wav"), 48_000, stream_min_samples(), None).unwrap().unwrap();
                let id = e.session().sources[0].id;
                e.session_mut().pool.insert(id, audio);
            }
            let gone = crate::io::DiskGoes::after(0);
            assert!(e.execute("session.save", &json!({})).is_err());
            drop(gone);
            assert!(dir.0.join("Song/Audio Files/Vox.wav").is_file(), "the file that was left");
            while e.undo() {}
            save_session(&mut e, &path).unwrap();
            assert_eq!(levels_at(&path), [0.25, 0.5, 0.75], "streamed: {streamed}");
        }
    }

    /// The disk goes away while a clip's missing file is written again, under the name it had.
    #[test]
    fn an_unfinished_file_is_not_taken_for_the_audio_it_was_written_for() {
        for streamed in [false, true] {
            let dir = Scratch::new(&format!("disk-goes-own-{streamed}"));
            let path = dir.0.join("Song/Song.scraft").to_string_lossy().into_owned();
            let mut e = with_take(0.5);
            save_session(&mut e, &path).unwrap();
            let id = e.session().sources[0].id;
            let file = dir.0.join("Song").join(&e.session().sources[0].path);
            let kept = dir.0.join("kept.wav");
            std::fs::rename(&file, &kept).unwrap();
            if streamed {
                let _threshold = StreamThreshold::set(1);
                e.session_mut().pool.insert(id, stream_file(&kept, 48_000, stream_min_samples(), None).unwrap().unwrap());
            }
            let gone = crate::io::DiskGoes::after(0);
            assert!(e.execute("session.save", &json!({})).is_err());
            drop(gone);
            assert!(e.is_dirty(), "the take is still to be written");
            let left = std::fs::File::options().write(true).open(&file).unwrap();
            left.set_len(left.metadata().unwrap().len() / 2).unwrap();
            e.execute("session.save", &json!({})).unwrap();
            assert!(!e.is_dirty(), "a save settles it");
            let s = reopen(&path);
            let frames = |e: &Engine| soundcraft_mix::source_frames(e.session().pool.get(id).unwrap());
            assert_eq!(frames(&s), frames(&e), "streamed: {streamed}");
        }
    }

    /// The disk is full while a clip's missing file is written again, and the part written is removed: only
    /// memory has the audio, also when the clip has another name than its file.
    #[test]
    fn a_song_whose_audio_found_no_room_counts_as_changed() {
        for (streamed, renamed) in [(false, false), (true, false), (false, true)] {
            let dir = Scratch::new(&format!("disk-full-{streamed}-{renamed}"));
            let path = dir.0.join("Song/Song.scraft").to_string_lossy().into_owned();
            let mut e = with_take(0.5);
            save_session(&mut e, &path).unwrap();
            if renamed {
                e.session_mut().sources[0].name = "Lead".into();
                save_session(&mut e, &path).unwrap();
            }
            let id = e.session().sources[0].id;
            let file = dir.0.join("Song").join(&e.session().sources[0].path);
            let kept = dir.0.join("kept.wav");
            std::fs::rename(&file, &kept).unwrap();
            if streamed {
                let _threshold = StreamThreshold::set(1);
                e.session_mut().pool.insert(id, stream_file(&kept, 48_000, stream_min_samples(), None).unwrap().unwrap());
            }
            e.mark_clean();
            let full = crate::io::DiskGoes::full();
            assert!(e.execute("session.save", &json!({})).is_err());
            drop(full);
            assert!(!file.exists() && e.is_dirty(), "streamed: {streamed}, renamed: {renamed}");
            e.execute("session.save", &json!({})).unwrap();
            assert!(!e.is_dirty(), "a save settles it");
            let frames = |e: &Engine| soundcraft_mix::source_frames(e.session().pool.get(id).unwrap());
            assert_eq!(frames(&reopen(&path)), frames(&e));
        }
    }

    /// The same for a song saved by its bare file name, which goes into the working folder. The test runs again in a
    /// process of its own for that, as the working folder is the whole process's.
    #[test]
    fn a_song_saved_by_a_bare_name_counts_as_changed_when_its_audio_found_no_room() {
        const CHILD: &str = "SOUNDCRAFT_TEST_BARE_NAME";
        if std::env::var_os(CHILD).is_none() {
            let dir = Scratch::new("bare-name");
            let test = "io::session::save_tests::a_song_saved_by_a_bare_name_counts_as_changed_when_its_audio_found_no_room";
            let exe = std::env::current_exe().unwrap();
            let out = std::process::Command::new(exe).args([test, "--exact"]).env(CHILD, "1").current_dir(&dir.0).output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && text.contains("1 passed"), "{text}{}", String::from_utf8_lossy(&out.stderr));
            return;
        }
        let mut e = with_take(0.5);
        e.execute("session.save_as", &json!({"path": "Song.scraft"})).unwrap();
        std::fs::remove_file(&e.session().sources[0].path).unwrap();
        let full = crate::io::DiskGoes::full();
        assert!(e.execute("session.save", &json!({})).is_err());
        drop(full);
        assert!(e.is_dirty(), "only memory has the audio");
        e.execute("session.save", &json!({})).unwrap();
        assert!(!e.is_dirty(), "a save settles it");
        reopen("Song.scraft");
    }

    /// The song's own file went away and Save As to another folder finds no room: only memory has the audio.
    /// With its files in place, or its whole folder away, the song is as saved as it was.
    #[test]
    fn a_failed_save_as_leaves_a_song_whose_own_audio_is_gone_changed() {
        for (away, changed) in [("nothing", false), ("file", true), ("folder", false)] {
            let dir = Scratch::new(&format!("save-as-fails-{away}"));
            let path = dir.0.join("Song/Song.scraft").to_string_lossy().into_owned();
            let copy = dir.0.join("Copy/Copy.scraft").to_string_lossy().into_owned();
            let mut e = with_take(0.5);
            save_session(&mut e, &path).unwrap();
            let id = e.session().sources[0].id;
            match away {
                "file" => std::fs::remove_file(dir.0.join("Song").join(&e.session().sources[0].path)).unwrap(),
                "folder" => std::fs::rename(dir.0.join("Song"), dir.0.join("Away")).unwrap(),
                _ => {}
            }
            let full = crate::io::DiskGoes::full();
            assert!(e.execute("session.save", &json!({"path": copy})).is_err());
            drop(full);
            assert_eq!(e.is_dirty(), changed, "{away} is away");
            if away == "file" {
                e.execute("session.save", &json!({})).unwrap();
                assert!(!e.is_dirty(), "a save settles it");
                let frames = |e: &Engine| soundcraft_mix::source_frames(e.session().pool.get(id).unwrap());
                assert_eq!(frames(&reopen(&path)), frames(&e));
            }
        }
    }

    /// The audio is written under the clip's new name, but the song file, which can't be, still names the file
    /// that went away.
    #[test]
    fn a_song_file_that_still_names_a_gone_file_leaves_the_song_changed() {
        let dir = Scratch::new("song-file-fails");
        let path = dir.0.join("Song/Song.scraft").to_string_lossy().into_owned();
        let mut e = with_take(0.5);
        save_session(&mut e, &path).unwrap();
        e.session_mut().sources[0].name = "Lead".into();
        save_session(&mut e, &path).unwrap();
        let id = e.session().sources[0].id;
        std::fs::remove_file(dir.0.join("Song").join(&e.session().sources[0].path)).unwrap();
        // A folder where the song file is written first.
        let in_the_way = dir.0.join("Song/Song.scraft.tmp");
        std::fs::create_dir(&in_the_way).unwrap();
        assert!(e.execute("session.save", &json!({})).is_err());
        assert!(dir.0.join("Song/Audio Files/Lead.wav").exists(), "the audio was written");
        assert!(e.is_dirty(), "but the song file doesn't name it");
        std::fs::remove_dir(&in_the_way).unwrap();
        e.execute("session.save", &json!({})).unwrap();
        assert!(!e.is_dirty(), "a save settles it");
        let frames = |e: &Engine| soundcraft_mix::source_frames(e.session().pool.get(id).unwrap());
        assert_eq!(frames(&reopen(&path)), frames(&e));
        assert_eq!(
            std::fs::read_dir(dir.0.join("Song/Audio Files"))
                .unwrap()
                .filter(|f| f.as_ref().unwrap().path().extension().is_some_and(|x| x == "wav"))
                .count(),
            1,
            "written once"
        );
    }

    /// With the disk away, nothing tells that `vox.wav` and `Vox.wav` are one file on it.
    #[test]
    fn names_that_differ_in_case_count_as_one_file_after_a_failed_save() {
        let dir = Scratch::new("case-away");
        let (mut e, path) = moved_away(&dir, ["vox", "Vox", "Lead"]);
        std::fs::create_dir_all(&path).unwrap();
        assert!(save_session(&mut e, &path).is_err());
        while e.undo() {}
        let unsaved: Vec<_> = e.session().sources.iter().map(|src| src.unsaved).collect();
        // Where the disk takes the two names for one, the save gave `Vox` another name than its file had.
        let gone = !dir.0.join("Song").join(&e.session().sources[1].path).is_file();
        assert_eq!(unsaved, [true, gone, false], "the audio of vox.wav is written again, Lead has its file");
    }

    /// Where a link in the session's folder leads isn't looked up where automation may not read.
    #[cfg(unix)]
    #[test]
    fn a_failed_save_looks_up_no_link_the_read_root_hides() {
        let dir = Scratch::new("hidden-link");
        let (mut e, path) = moved_away(&dir, ["Old", "Vox", "Lead"]);
        std::fs::create_dir_all(&path).unwrap();
        let media = dir.0.join("Song/Audio Files");
        std::fs::create_dir_all(&media).unwrap();
        std::os::unix::fs::symlink(media.join("Vox.wav"), media.join("Old.wav")).unwrap();
        let other = dir.0.join("Other");
        std::fs::create_dir_all(&other).unwrap();
        let roots = crate::file_access::AutomationRoots::new(&[&other], &[&dir.0]).unwrap();
        assert!(crate::file_access::confine(roots.as_ref(), || save_session(&mut e, &path)).is_err());
        while e.undo() {}
        assert!(!e.session().sources[0].unsaved, "where Old.wav leads isn't told");
    }

    fn long_takes(dir: &Scratch, tracks: usize, frames: usize) -> String {
        let mut e = Engine::default();
        let s = e.session_mut();
        for k in 0..tracks {
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
            let wave = |c: usize| (0..frames).map(|i| ((i * (k + 3) + c * 7) % 2_001) as f32 / 1_000.0 - 1.0).collect();
            let buf = AudioBuffer { sample_rate: 48_000, channels: vec![wave(0), wave(1)] };
            let src = add_source(s, &format!("Take {k}"), buf, None, FileFormat::Wav);
            let id = s.new_clip_id();
            let mut clip = Clip::audio(id, "Take", src, 300 * k as i64, 1_000 * k as i64, frames as i64 - 5_000);
            clip.fade_in.len = 2_000;
            crate::edit::place_clip(s, t, clip);
        }
        let path = dir.0.join("Long/Long.scraft").to_string_lossy().into_owned();
        save_session(&mut e, &path).unwrap();
        path
    }

    fn sample_bytes(e: &Engine) -> usize {
        let s = e.session();
        s.sources.iter().filter_map(|src| s.pool.get(src.id)).map(|a| a.buffer.channels.iter().map(|c| c.len() * 4).sum::<usize>()).sum()
    }

    #[test]
    fn long_takes_play_from_disk_within_a_memory_bound_and_sound_as_decoded() {
        // #1403: long PCM files at the session rate are not decoded into memory on open.
        let dir = Scratch::new("stream-open");
        let (tracks, frames) = (3, 96 * soundcraft_mix::STREAM_BLOCK);
        let path = long_takes(&dir, tracks, frames);
        let decoded = reopen(&path);
        assert_eq!(sample_bytes(&decoded), tracks * 2 * frames * 4, "below the threshold a file is decoded");
        let _threshold = StreamThreshold::set(1 << 20);
        let mut disk = reopen(&path);
        assert_eq!(sample_bytes(&disk), 0, "the pool holds no samples of a streamed file");
        let range = Range::new(0, frames as i64 + 10_000);
        assert_eq!(soundcraft_mix::render_range(disk.session(), range, 1_024), soundcraft_mix::render_range(decoded.session(), range, 1_024));
        let streams: Vec<_> = disk.session().sources.iter().filter_map(|src| soundcraft_mix::streamed(disk.session().pool.get(src.id)?)).collect();
        assert_eq!(streams.len(), tracks);
        let cache_bound = soundcraft_mix::STREAM_CACHE_BLOCKS * soundcraft_mix::STREAM_BLOCK * 2 * 4;
        let held: usize = streams.iter().map(|st| st.cached_bytes() + st.overview_bytes()).sum();
        let overview: usize = streams.iter().map(|st| st.overview_bytes()).sum();
        assert!(held <= tracks * cache_bound + overview, "{held} bytes held");
        assert!(held * 2 < sample_bytes(&decoded), "{held} bytes held for {} decoded", sample_bytes(&decoded));
        let health = disk.execute("session.audio_health", &json!({})).unwrap();
        assert_eq!(health["healthy"], true, "{health}");
        let copy = dir.0.join("Copy/Long.scraft").to_string_lossy().into_owned();
        save_session_copy(&mut disk, &copy).unwrap();
        drop(_threshold);
        let copied = reopen(&copy);
        assert_eq!(soundcraft_mix::render_range(copied.session(), range, 1_024), soundcraft_mix::render_range(decoded.session(), range, 1_024));
    }

    /// The streamed takes of `e`, once every overview waiting to be saved is written.
    fn takes(e: &Engine) -> Vec<Arc<soundcraft_mix::StreamedAudio>> {
        assert!(super::super::finish_overviews(std::time::Duration::from_secs(60)));
        let s = e.session();
        s.sources.iter().map(|src| soundcraft_mix::streamed(s.pool.get(src.id).unwrap()).expect("the take plays from disk")).collect()
    }

    fn loaded(e: &Engine) -> Vec<bool> {
        takes(e).iter().map(|st| st.overview_loaded()).collect()
    }

    /// The files in the session folder's peak file folder.
    fn peak_files(folder: &Path) -> Vec<PathBuf> {
        let Ok(dir) = std::fs::read_dir(folder.join(super::super::overviews::FOLDER)) else { return Vec::new() };
        dir.map(|f| f.unwrap().path()).collect()
    }

    #[test]
    fn a_session_opened_again_loads_the_overviews_it_saved() {
        // #2229: the first open scans each take for its waveform; later ones load what that saved.
        let dir = Scratch::new("overviews");
        let path = long_takes(&dir, 2, 5 * soundcraft_mix::STREAM_BLOCK + 99);
        let _threshold = StreamThreshold::set(1 << 10);
        let first = reopen(&path);
        assert_eq!(loaded(&first), [false, false]);
        let files = peak_files(&dir.0.join("Long"));
        assert!(files.len() == 2 && files.iter().all(|f| f.extension().is_some_and(|e| e == "peaks")), "{files:?}");
        let second = reopen(&path);
        assert_eq!(loaded(&second), [true, true]);
        for (a, b) in takes(&first).iter().zip(takes(&second)) {
            assert_eq!((a.overview(), a.power()), (b.overview(), b.power()));
        }
        // One damaged file costs one scan, and is put right.
        std::fs::write(&files[0], b"CRFTPEAK").unwrap();
        assert_eq!(loaded(&reopen(&path)).iter().filter(|l| **l).count(), 1);
        assert_eq!(loaded(&reopen(&path)), [true, true]);
        // The overviews go with a copy of the session's folder that keeps the files' times.
        for sub in ["", "Audio Files", super::super::overviews::FOLDER] {
            let (from, to) = (dir.0.join("Long").join(sub), dir.0.join("Copied").join(sub));
            std::fs::create_dir_all(&to).unwrap();
            for file in std::fs::read_dir(from).unwrap().map(|f| f.unwrap().path()).filter(|f| f.is_file()) {
                let copy = to.join(file.file_name().unwrap());
                std::fs::copy(&file, &copy).unwrap();
                let time = std::fs::metadata(&file).unwrap().modified().unwrap();
                std::fs::OpenOptions::new().write(true).open(&copy).unwrap().set_modified(time).unwrap();
            }
        }
        assert_eq!(loaded(&reopen(&dir.0.join("Copied/Long.scraft").to_string_lossy())), [true, true]);
    }

    #[test]
    fn save_as_saves_the_overviews_of_the_takes_it_copies() {
        let dir = Scratch::new("overviews-save-as");
        let path = long_takes(&dir, 1, 5 * soundcraft_mix::STREAM_BLOCK);
        let _threshold = StreamThreshold::set(1 << 10);
        let mut e = reopen(&path);
        let copy = dir.0.join("Other/Other.scraft").to_string_lossy().into_owned();
        save_session(&mut e, &copy).unwrap();
        assert_eq!(loaded(&e), [false], "the copy is scanned once, by the save");
        assert_eq!(loaded(&reopen(&copy)), [true]);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn a_linked_takes_overview_is_saved_with_the_session_not_beside_the_take() {
        let dir = Scratch::new("overviews-linked");
        let path = long_takes(&dir, 1, 5 * soundcraft_mix::STREAM_BLOCK);
        let library = dir.0.join("Library");
        std::fs::create_dir(&library).unwrap();
        let take = library.join("Take.wav");
        std::fs::rename(dir.0.join("Long").join(&reopen(&path).session().sources[0].path), &take).unwrap();
        let _threshold = StreamThreshold::set(1 << 10);
        let mut e = Engine::default();
        e.execute("file.import_audio", &json!({"link": true, "path": take})).unwrap();
        let linked = dir.0.join("Linked/Linked.scraft").to_string_lossy().into_owned();
        save_session(&mut e, &linked).unwrap();
        assert!(e.session().sources[0].reference.digest.is_some(), "the take is checked by its digest on each open");
        assert_eq!(loaded(&reopen(&linked)), [false]);
        assert_eq!(loaded(&reopen(&linked)), [true]);
        assert_eq!(peak_files(&dir.0.join("Linked")).len(), 1);
        assert_eq!(std::fs::read_dir(&library).unwrap().count(), 1, "nothing is written beside the take");
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn a_session_in_a_media_folder_writes_no_overviews_there() {
        // Its scan, which opening a session can start, fails when the folder changes under it.
        let dir = Scratch::new("overviews-media-folder");
        let path = long_takes(&dir, 1, 5 * soundcraft_mix::STREAM_BLOCK);
        let _threshold = StreamThreshold::set(1 << 10);
        let mut e = Engine::default();
        e.execute("media.configure", &json!({"enabled": true, "folders": [dir.0]})).unwrap();
        open_session(&mut e, &path).unwrap();
        assert_eq!(loaded(&e), [false]);
        let cache = dir.0.join("Long").join(super::super::overviews::FOLDER);
        assert!(!cache.exists());

        // Nor when only the folder they would go into is a Media Folder, made or not.
        e.execute("media.configure", &json!({"enabled": true, "folders": [cache]})).unwrap();
        open_session(&mut e, &path).unwrap();
        assert_eq!(loaded(&e), [false]);
        assert!(!cache.exists());
        std::fs::create_dir(&cache).unwrap();
        open_session(&mut e, &path).unwrap();
        assert_eq!(loaded(&e), [false]);
        assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 0);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn media_folders_set_after_opening_or_hidden_from_automation_count_too() {
        use crate::file_access::{AutomationRoots, confine};
        let dir = Scratch::new("overviews-media-later");
        let path = long_takes(&dir, 1, 5 * soundcraft_mix::STREAM_BLOCK);
        let song = dir.0.join("Long");
        let _threshold = StreamThreshold::set(1 << 10);
        // Another drive's folder that isn't there doesn't stop them.
        let mut e = Engine::default();
        e.execute("media.configure", &json!({"enabled": true, "folders": [dir.0.join("Unplugged").join("Media")]})).unwrap();
        open_session(&mut e, &path).unwrap();
        assert_eq!(loaded(&e), [false]);
        assert_eq!(peak_files(&song).len(), 1);

        // The writer asks when it writes, so a Media Folder set after the session opened counts.
        let waiting = super::Overviews::of_session(Path::new(&path), &e).unwrap().file_of(&song.join("Take.wav"));
        assert!(!waiting.in_media_folder());
        e.execute("media.configure", &json!({"enabled": true, "folders": [dir.0]})).unwrap();
        assert!(waiting.in_media_folder());

        // Automation that may only see the session can't look at the Media Folder around it.
        std::fs::remove_file(peak_files(&song).remove(0)).unwrap();
        let inside = AutomationRoots::new(&[&song], &[&song]).unwrap();
        confine(inside.as_ref(), || open_session(&mut e, &path)).unwrap();
        assert_eq!(loaded(&e), [false]);
        assert_eq!(peak_files(&song), Vec::<PathBuf>::new());

        // Set the way the desktop's `ui.set` sets them, not by a command, they count as well.
        let mut e = Engine::default();
        let waiting = super::Overviews::of_session(Path::new(&path), &e).unwrap().file_of(&song.join("Take.wav"));
        assert!(!waiting.in_media_folder());
        e.set_media_catalog(serde_json::from_value(json!({"enabled": true, "folders": [dir.0]})).unwrap());
        assert!(waiting.in_media_folder());

        // The cache folder isn't there, and the Media Folder named for it is written in another case.
        std::fs::remove_dir_all(song.join(super::super::overviews::FOLDER)).unwrap();
        let other = song.join(super::super::overviews::FOLDER.to_lowercase());
        e.set_media_catalog(serde_json::from_value(json!({"enabled": true, "folders": [other]})).unwrap());
        assert!(waiting.in_media_folder());
    }

    #[test]
    fn only_an_old_part_of_an_overview_is_cleaned_up() {
        // Another SoundCraft that has the session open may still be writing a recent one.
        let dir = Scratch::new("overviews-parts");
        let path = long_takes(&dir, 1, 5 * soundcraft_mix::STREAM_BLOCK);
        let _threshold = StreamThreshold::set(1 << 10);
        assert_eq!(loaded(&reopen(&path)), [false]);
        let saved = peak_files(&dir.0.join("Long")).remove(0);
        let part = |n: &str| PathBuf::from(format!("{}.{n}.part", saved.display()));
        let (live, old) = (part("0-0"), part("0-1"));
        for file in [&live, &old, &saved] {
            std::fs::write(file, b"half").unwrap();
        }
        let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(24 * 60 * 60);
        std::fs::OpenOptions::new().write(true).open(&old).unwrap().set_modified(long_ago).unwrap();
        assert_eq!(loaded(&reopen(&path)), [false], "the damaged overview is written again");
        assert_eq!((live.exists(), old.exists()), (true, false));

        // An hour later it is no longer recent, and goes though the overview is whole and isn't written again.
        std::fs::OpenOptions::new().write(true).open(&live).unwrap().set_modified(long_ago).unwrap();
        assert_eq!(loaded(&reopen(&path)), [true]);
        assert!(!live.exists());
    }

    #[test]
    fn a_session_whose_overviews_cannot_be_written_opens_as_before() {
        let dir = Scratch::new("overviews-refused");
        let path = long_takes(&dir, 1, 5 * soundcraft_mix::STREAM_BLOCK);
        let _threshold = StreamThreshold::set(1 << 10);
        // A file of the folder's name: no peak file can be made on any platform.
        std::fs::write(dir.0.join("Long").join(super::super::overviews::FOLDER), b"taken").unwrap();
        for _ in 0..2 {
            let e = reopen(&path);
            assert_eq!(loaded(&e), [false]);
            assert!(takes(&e)[0].overview()[0].iter().any(|p| p.1 > 0.5), "the waveform is there");
        }
    }

    #[test]
    fn an_agent_saves_overviews_only_inside_its_write_root() {
        use crate::file_access::{AutomationRoots, confine};
        let dir = Scratch::new("overviews-confined");
        let path = long_takes(&dir, 1, 5 * soundcraft_mix::STREAM_BLOCK);
        let song = dir.0.join("Long");
        let out = dir.0.join("Out");
        std::fs::create_dir(&out).unwrap();
        let _threshold = StreamThreshold::set(1 << 10);
        let outside = AutomationRoots::new(&[&song], &[&out]).unwrap();
        assert_eq!(loaded(&confine(outside.as_ref(), || reopen(&path))), [false]);
        assert!(!song.join(super::super::overviews::FOLDER).exists(), "written outside the write root");
        let inside = AutomationRoots::new(&[&song], &[&song]).unwrap();
        assert_eq!(loaded(&confine(inside.as_ref(), || reopen(&path))), [false]);
        assert_eq!(peak_files(&song).len(), 1);
        // What is there already is read under the read root alone.
        assert_eq!(loaded(&confine(outside.as_ref(), || reopen(&path))), [true]);
    }

    #[test]
    fn a_room_tone_is_set_and_filled_from_a_streamed_take() {
        // A streamed take holds no samples in the pool: room tone must measure it by its file.
        let dir = Scratch::new("stream-room-tone");
        let path = long_takes(&dir, 1, 4 * soundcraft_mix::STREAM_BLOCK);
        let _threshold = StreamThreshold::set(1 << 10);
        let mut e = reopen(&path);
        assert_eq!(sample_bytes(&e), 0, "the take plays from disk");
        let (t, clip) = e.session().tracks.iter().find_map(|t| Some((t.id, t.clips().first()?.clone()))).unwrap();
        e.session_mut().edit.selected_tracks = vec![t];
        e.execute("edit.room_tone_set", &json!({"clip": clip.id.0})).unwrap();
        let after = clip.end();
        let r = e.execute("edit.room_tone_fill", &json!({"start": after, "end": after + 48_000})).unwrap();
        assert!(r["clips"].as_u64() > Some(0), "{r}");
    }

    #[test]
    fn a_sampler_sample_stays_in_memory_when_a_stream_eligible_session_reopens() {
        let dir = Scratch::new("stream-sampler");
        let tone: Vec<f32> = (0..48_000).map(|i| 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin()).collect();
        let buf = AudioBuffer { sample_rate: 48_000, channels: vec![tone] };
        let bytes = craft_audio::encode(&buf, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap();
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "instrument", "format": "stereo"})).unwrap();
        let t = e.session().tracks.last().unwrap().id;
        crate::io::load_sampler_bytes(&mut e, t, "tone.wav", &bytes).unwrap();
        let mut seq = soundcraft_midi::Sequence::default();
        seq.notes.push(soundcraft_midi::Note {
            pitch: 60,
            velocity: 127,
            release_velocity: 64,
            channel: 0,
            start: 0,
            length: soundcraft_time::TICKS_PER_QUARTER,
        });
        let s = e.session_mut();
        let cid = s.new_clip_id();
        crate::edit::place_clip(s, t, Clip::midi(cid, "notes", 0, 48_000 * 2, seq));
        let path = dir.0.join("Sampler/Sampler.scraft").to_string_lossy().into_owned();
        save_session(&mut e, &path).unwrap();
        let range = Range::new(0, 48_000);
        let before = soundcraft_mix::render_range(e.session(), range, 512);
        let _threshold = StreamThreshold::set(1 << 12);
        let back = reopen(&path);
        let id = back.session().track(t).unwrap().instrument.as_ref().and_then(|i| i.sample).unwrap();
        let audio = back.session().pool.get(id).unwrap();
        assert!(!audio.buffer.channels.is_empty() && !audio.buffer.channels[0].is_empty(), "the sampler keeps its sample");
        assert!(soundcraft_mix::streamed(audio).is_none());
        let after = soundcraft_mix::render_range(back.session(), range, 512);
        assert!(after[0].iter().fold(0.0f32, |m, v| m.max(v.abs())) > 0.05, "the note sounds");
        assert_eq!(after, before);
    }
    #[test]
    fn an_over_budget_split_of_a_streamed_take_is_refused_before_any_decode() {
        let dir = Scratch::new("stream-split");
        let frames = 96 * soundcraft_mix::STREAM_BLOCK;
        let path = long_takes(&dir, 1, frames);
        let _threshold = StreamThreshold::set(1 << 20);
        let mut e = reopen(&path);
        let src = e.session().sources[0].clone();
        assert!(soundcraft_mix::streamed(e.session().pool.get(src.id).unwrap()).is_some());
        std::fs::remove_dir_all(dir.0.join("Long/Audio Files")).unwrap();
        let (tracks, sources) = (e.session().tracks.len(), e.session().sources.len());
        let _budget = crate::cmd::track::SplitBudget::set(frames);
        let err = e.execute("track.split_into_mono", &json!({"track": e.session().tracks[0].id.0})).unwrap_err().to_string();
        assert!(err.contains("too much audio"), "refused from the metadata, not by a failed read: {err}");
        assert_eq!((e.session().tracks.len(), e.session().sources.len()), (tracks, sources));
    }
    #[test]
    fn a_split_counts_retained_output_with_the_live_decode_of_the_next_take() {
        let dir = Scratch::new("stream-split-peak");
        let frames = 96 * soundcraft_mix::STREAM_BLOCK;
        let path = long_takes(&dir, 2, frames);
        let _threshold = StreamThreshold::set(1 << 20);
        let mut e = reopen(&path);
        let ids: Vec<_> = e.session().tracks.iter().map(|t| t.id.0).collect();
        let (tracks, sources) = (e.session().tracks.len(), e.session().sources.len());
        let _budget = crate::cmd::track::SplitBudget::set(frames * 4);
        for id in &ids {
            e.execute("track.split_into_mono", &json!({"track": id})).expect("one take fits the budget alone");
            e.execute("edit.undo", &json!({})).unwrap();
        }
        let err = e.execute("track.split_into_mono", &json!({"tracks": ids})).unwrap_err().to_string();
        assert!(err.contains("too much audio"), "{err}");
        assert_eq!((e.session().tracks.len(), e.session().sources.len()), (tracks, sources));
    }
    #[test]
    fn a_bounce_fails_when_a_streamed_block_cannot_be_read() {
        let dir = Scratch::new("stream-bounce");
        let frames = 96 * soundcraft_mix::STREAM_BLOCK;
        let path = long_takes(&dir, 1, frames);
        let _threshold = StreamThreshold::set(1 << 20);
        let e = reopen(&path);
        let file = dir.0.join("Long").join(&e.session().sources[0].path);
        std::fs::OpenOptions::new().write(true).open(&file).unwrap().set_len(1 << 16).unwrap();
        let out = dir.0.join("bounce.wav");
        let r = Range::new(0, frames as i64);
        let bounce = crate::io::Bounce::new(e.session_arc(), &out, r, &craft_audio::EncodeOptions::default(), None, false, false).unwrap();
        let err = bounce.run().unwrap_err().to_string();
        assert!(err.contains("could not be read"), "{err}");
    }
    /// The stem of a muted track is left out when its send plays nothing, but not when its audio can't be read.
    #[test]
    fn stems_fail_when_the_audio_of_a_muted_tracks_send_cannot_be_read() {
        let dir = Scratch::new("stream-stems");
        let frames = 96 * soundcraft_mix::STREAM_BLOCK;
        let path = long_takes(&dir, 1, frames);
        let _threshold = StreamThreshold::set(1 << 20);
        let end = frames as i64 - 5_000;
        let r = Range::new(end - 1_024, end);
        // Opened anew each time, so nothing of the take is in memory yet.
        let open = || {
            let mut e = reopen(&path);
            let s = e.session_mut();
            let verb = soundcraft_model::Route::Bus(s.add_bus("Verb", ChannelFormat::Stereo));
            let ret = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
            s.track_mut(ret).unwrap().mixer.input = verb.clone();
            let mut send = soundcraft_model::SendSlot::new(verb);
            (send.pre_fader, send.level_db) = (true, 0.0);
            let take = s.tracks.iter_mut().find(|t| !t.clips().is_empty()).unwrap();
            take.mixer.mute = true;
            take.mixer.sends[0] = Some(send);
            e
        };
        let stems = |e: &Engine, name: &str| {
            let out = dir.0.join(name);
            std::fs::create_dir_all(&out).unwrap();
            crate::io::bounce_stems(e, &out.to_string_lossy(), r, &craft_audio::EncodeOptions::default())
        };
        assert_eq!(stems(&open(), "whole").unwrap().len(), 1, "the send is heard");
        let e = open();
        let file = dir.0.join("Long").join(&e.session().sources[0].path);
        std::fs::OpenOptions::new().write(true).open(&file).unwrap().set_len(1 << 16).unwrap();
        let err = stems(&e, "cut").unwrap_err().to_string();
        assert!(err.contains("could not be read"), "{err}");
    }
    #[test]
    fn a_failed_bounce_stays_failed_when_stepped_again() {
        let dir = Scratch::new("stream-bounce-retry");
        let frames = 96 * soundcraft_mix::STREAM_BLOCK;
        let path = long_takes(&dir, 1, frames);
        let _threshold = StreamThreshold::set(1 << 20);
        let e = reopen(&path);
        let file = dir.0.join("Long").join(&e.session().sources[0].path);
        std::fs::OpenOptions::new().write(true).open(&file).unwrap().set_len(1 << 16).unwrap();
        let out = dir.0.join("bounce.wav");
        // One block at the clip's end, so the failing block is also the last one.
        let end = frames as i64 - 5_000;
        let r = Range::new(end - 1_024, end);
        let mut bounce = crate::io::Bounce::new(e.session_arc(), &out, r, &craft_audio::EncodeOptions::default(), None, false, false).unwrap();
        let err = loop {
            match bounce.step(|| true) {
                Ok(Some(_)) => panic!("the bounce completed without the unreadable block"),
                Ok(None) => {}
                Err(err) => break err,
            }
        };
        assert!(err.to_string().contains("could not be read"), "{err}");
        assert!(bounce.step(|| true).is_err(), "a retry finished the bounce");
        assert!(!out.exists(), "a truncated file was written");
    }

    #[test]
    fn offline_edits_leave_the_session_intact_on_a_stream_read_failure() {
        let dir = Scratch::new("stream-offline-edits");
        let path = long_takes(&dir, 1, 4 * soundcraft_mix::STREAM_BLOCK);
        let end = 4 * soundcraft_mix::STREAM_BLOCK as i64;
        let _threshold = StreamThreshold::set(1 << 10);
        let mut e = reopen(&path);
        let track = &e.session().tracks[0];
        let track_id = track.id.0;
        let clip_id = track.clips()[0].id.0;
        let file = dir.0.join("Long").join(&e.session().sources[0].path);
        std::fs::OpenOptions::new().write(true).open(&file).unwrap().set_len(1 << 16).unwrap();
        let before = e.session_arc();

        for (command, params) in [
            ("clip.gain_render", json!({"clips": [clip_id]})),
            ("audiosuite.process", json!({"process": "duplicate", "clips": [clip_id]})),
            ("track.commit", json!({"tracks": [track_id]})),
            // Unreadable audio must not be scanned as silence or as no transients.
            ("edit.strip_silence", json!({"tracks": [track_id], "start": 0, "end": end})),
            ("edit.separate_at_transients", json!({"tracks": [track_id], "start": 0, "end": end})),
            ("edit.copy_audio_as_midi", json!({"track": track_id, "start": 0, "end": end})),
        ] {
            let err = e.execute(command, &params).unwrap_err();
            assert!(err.to_string().contains("could not be read"), "{command}: {err}");
            assert_eq!(e.session(), &*before, "{command} changed the session on failure");
        }
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn registered_clip_exports_fail_without_writing_or_journaling_unreadable_audio() {
        use crate::io::ClipExport;

        for deferred in [false, true] {
            let dir = Scratch::new("stream-clip-export");
            let path = long_takes(&dir, 1, 4 * soundcraft_mix::STREAM_BLOCK);
            let _threshold = StreamThreshold::set(1 << 10);
            let mut e = reopen(&path);
            let clip = e.session().tracks[0].clips()[0].id;
            let file = dir.0.join("Long").join(&e.session().sources[0].path);
            let output = dir.0.join("exports");
            let params = json!({"clips": [clip.0], "dir": output});
            let before = e.session_arc();
            let journal = e.journal.clone();
            std::fs::OpenOptions::new().write(true).open(&file).unwrap().set_len(1 << 16).unwrap();

            let result = if deferred {
                e.prepare_clip_export(&params).unwrap().run().map(|finished| {
                    finished.finish(&mut e);
                })
            } else {
                e.execute(ClipExport::COMMAND, &params).map(|_| ())
            };
            let err = result.unwrap_err().to_string();
            assert!(err.contains("a streamed source could not be read"), "deferred={deferred}: {err}");
            assert!(output.read_dir().unwrap().next().is_none(), "deferred={deferred}: wrote an export");
            assert_eq!(e.journal, journal);
            assert_eq!(e.session(), before.as_ref());
        }
    }

    #[test]
    fn save_as_moves_a_streamed_take_to_the_saved_copy() {
        let dir = Scratch::new("stream-save-as");
        let frames = 96 * soundcraft_mix::STREAM_BLOCK;
        let path = long_takes(&dir, 1, frames);
        let decoded = reopen(&path);
        let range = Range::new(0, frames as i64);
        let want = soundcraft_mix::render_range(decoded.session(), range, 1_024);
        let _threshold = StreamThreshold::set(1 << 20);
        let mut e = reopen(&path);
        let moved = dir.0.join("Moved/Moved.scraft").to_string_lossy().into_owned();
        save_session(&mut e, &moved).unwrap();
        let st = &takes(&e)[0];
        assert!(st.path().starts_with(dir.0.join("Moved")), "{}", st.path().display());
        std::fs::remove_dir_all(dir.0.join("Long")).unwrap();
        assert_eq!(soundcraft_mix::render_range(e.session(), range, 1_024), want);
    }

    #[test]
    fn a_paste_after_save_as_still_finds_the_copied_streamed_take_held() {
        let dir = Scratch::new("stream-save-as-paste");
        let frames = 96 * soundcraft_mix::STREAM_BLOCK;
        let path = long_takes(&dir, 1, frames);
        let _threshold = StreamThreshold::set(1 << 20);
        let mut e = reopen(&path);
        let (track, source) = (e.session().tracks[0].id, e.session().sources[0].id);
        e.execute("edit.copy", &json!({"tracks": [track], "start": 0, "end": 10_000})).unwrap();
        let before = e.session().pool.get(source).unwrap().clone();
        let moved = dir.0.join("Moved/Moved.scraft").to_string_lossy().into_owned();
        save_session(&mut e, &moved).unwrap();
        assert!(!Arc::ptr_eq(&before, e.session().pool.get(source).unwrap()), "the save replaced the audio handle");
        let n = e.session().sources.len();
        e.execute("edit.paste", &json!({"tracks": [track], "at": frames as i64 + 48_000})).unwrap();
        let pasted = e.session().track(track).unwrap().clips().iter().map(|c| c.source()).collect::<Vec<_>>();
        assert_eq!(e.session().sources.len(), n, "the paste added a second copy of the take");
        assert!(pasted.iter().all(|s| *s == Some(source)), "{pasted:?}");
    }
    #[cfg(any(unix, windows))]
    #[test]
    fn identified_wave_above_the_stream_channel_limit_decodes_in_memory() {
        use craft_audio::{BwfInfo, BwfUmid, EncodeOptions};
        let dir = Scratch::new("wide");
        let file = dir.0.join("wide.wav");
        let opts = EncodeOptions::default().with_bwf(BwfInfo::default().with_umid(BwfUmid::from_material_uuid([4; 16])));
        let width = usize::from(soundcraft_mix::MAX_STREAM_CHANNELS) + 1;
        let wav = craft_audio::encode(&AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 256]; width] }, &opts).unwrap();
        std::fs::write(&file, wav).unwrap();
        let mut e = Engine::default();
        e.execute("media.configure", &json!({"enabled":true,"folders":[dir.0]})).unwrap();
        let _threshold = StreamThreshold::set(1);
        e.execute("file.import_audio", &json!({"link":true,"path":file})).unwrap();
        let src = &e.session().sources[0];
        assert!(src.media_identity.is_some());
        let audio = e.session().pool.get(src.id).unwrap();
        assert_eq!(audio.buffer.channels.len(), width);
        assert_eq!(audio.frames(), 256);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn undoing_sampler_clear_after_recovery_restores_real_samples() {
        use craft_audio::{BwfInfo, BwfUmid, EncodeOptions};
        let dir = Scratch::new("sampler-undo");
        let file = dir.0.join("take.wav");
        let session = dir.0.join("Mix.scraft");
        let opts = EncodeOptions::default().with_bwf(BwfInfo::default().with_umid(BwfUmid::from_material_uuid([5; 16])));
        let wav = craft_audio::encode(&AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4096]] }, &opts).unwrap();
        std::fs::write(&file, &wav).unwrap();
        let mut e = Engine::default();
        e.execute("media.configure", &json!({"enabled":true,"folders":[dir.0]})).unwrap();
        e.execute("file.import_audio", &json!({"link":true,"path":file})).unwrap();
        let id = e.session().sources[0].id;
        e.execute("track.new", &json!({"kind":"instrument","format":"stereo"})).unwrap();
        let t = e.session().tracks.last().unwrap().id;
        crate::io::load_sampler_bytes(&mut e, t, "tone.wav", &wav).unwrap();
        e.session_mut().track_mut(t).unwrap().instrument.as_mut().unwrap().sample = Some(id);
        e.execute("session.save", &json!({"path":session})).unwrap();
        std::fs::remove_file(&file).unwrap();
        let _threshold = StreamThreshold::set(1);
        e.execute("session.open", &json!({"path":session})).unwrap();
        assert!(!e.session().pool.contains(id));
        e.execute("mix.sampler_clear", &json!({"track":t.0})).unwrap();
        e.execute("session.save", &json!({})).unwrap();
        std::fs::write(dir.0.join("moved.wav"), wav).unwrap();
        e.execute("media.refresh", &json!({})).unwrap();
        assert!(e.undo());
        assert_eq!(e.session().track(t).unwrap().instrument.as_ref().unwrap().sample, Some(id));
        let sample = e.session().pool.get(id).unwrap();
        assert_eq!(sample.frames(), 4096);
        assert!(sample.buffer.channels[0][0] > 0.2);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn identified_pcm_streams_on_link_reopen_and_recovery() {
        use craft_audio::{BwfInfo, BwfUmid, EncodeOptions};
        use craft_media::mxf::{OpAtomPcm, PackageIds, write_opatom_pcm};
        let frames = 4 * soundcraft_mix::STREAM_BLOCK + 51;
        let opts = EncodeOptions::default().with_bwf(BwfInfo::default().with_umid(BwfUmid::from_material_uuid([9; 16])));
        let wav = craft_audio::encode(&AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; frames]] }, &opts).unwrap();
        let ids = PackageIds::from_seed("stream", "Dialogue");
        let opts = OpAtomPcm { sample_rate: 48_000, bits: 24, channels: 1, edit_rate: None, ids, timecode: None };
        let mxf = write_opatom_pcm(&opts, &vec![1_000_000; frames]).unwrap();
        for (name, bytes) in [("voice.wav", wav), ("boom.mxf", mxf)] {
            let dir = Scratch::new(name);
            let file = dir.0.join(name);
            let session = dir.0.join("Mix.scraft");
            let moved = dir.0.join(format!("copy-{name}"));
            std::fs::write(&file, &bytes).unwrap();
            let mut e = Engine::default();
            e.execute("media.configure", &json!({"enabled":true,"folders":[dir.0]})).unwrap();
            let _threshold = StreamThreshold::set(1 << 15);
            let linked = e.execute("file.import_audio", &json!({"link":true,"path":file})).unwrap();
            assert_eq!(linked["imported"][0]["frames"], frames);
            let check = |e: &Engine| {
                let src = &e.session().sources[0];
                assert!(src.media_identity.is_some());
                let audio = e.session().pool.get(src.id).unwrap();
                let disk = soundcraft_mix::streamed(audio).expect("identified take should stream");
                assert_eq!(disk.frames(), frames as u64);
                assert!(disk.decode_span(frames as u64 - 8, 8).unwrap()[0].iter().all(|x| *x > 0.1));
                soundcraft_mix::render_range(e.session(), Range::new(0, 4096), 128)
            };
            let expected = check(&e);
            assert!(expected[0].iter().any(|x| *x > 0.01));
            e.execute("session.save", &json!({"path":session})).unwrap();
            e.execute("session.open", &json!({"path":session})).unwrap();
            assert_eq!(check(&e), expected);
            std::fs::rename(&file, &moved).unwrap();
            e.execute("session.open", &json!({"path":session})).unwrap();
            e.execute("media.refresh", &json!({})).unwrap();
            assert_eq!(check(&e), expected);
            std::fs::write(&file, b"another file").unwrap();
            e.execute("session.save", &json!({})).unwrap();
            assert_eq!(check(&e), expected);
            let disk = soundcraft_mix::streamed(e.session().pool.get(e.session().sources[0].id).unwrap()).unwrap();
            assert_eq!(disk.path(), moved);
            let mut changed = bytes;
            changed[2000] ^= 1;
            std::fs::write(&moved, changed).unwrap();
            assert!(disk.decode_span(0, 100).is_err(), "changed bytes must not play");
        }
    }

    #[test]
    fn a_linked_take_streams_and_stays_where_it_is() {
        let dir = Scratch::new("stream-linked");
        let frames = 96 * soundcraft_mix::STREAM_BLOCK;
        let path = long_takes(&dir, 1, frames);
        let range = Range::new(0, frames as i64);
        let mut e = reopen(&path);
        let want = soundcraft_mix::render_range(e.session(), range, 1_024);
        let file = dir.0.join("Long").join(&e.session().sources[0].path);
        let src = &mut e.session_mut().sources[0];
        (src.path, src.reference.external) = (file.to_string_lossy().into_owned(), true);
        save_session(&mut e, &path).unwrap();

        let _threshold = StreamThreshold::set(1 << 20);
        let stream = |e: &Engine| {
            let src = e.session().sources.last().unwrap();
            soundcraft_mix::streamed(e.session().pool.get(src.id).unwrap()).expect("the take plays from disk").path().to_path_buf()
        };
        let mut e = reopen(&path);
        let moved = dir.0.join("Moved/Moved.scraft").to_string_lossy().into_owned();
        save_session(&mut e, &moved).unwrap();
        for e in [&e, &reopen(&moved)] {
            assert_eq!(stream(e), file, "Save As leaves a linked take where it is");
            assert_eq!(soundcraft_mix::render_range(e.session(), range, 1_024), want);
        }
        assert!(!dir.0.join("Moved/Audio Files").exists());

        let mut other = Engine::default();
        other.execute("file.import_session_data", &json!({"path": moved})).unwrap();
        assert_eq!(stream(&other), file);
        assert_eq!(other.session().sources.last().unwrap().frames, frames as u64);
    }
    /// A session opens files on this computer and on its own network share only. A link to another
    /// share can't be kept, so its audio is saved with the session, as an import does with it.
    #[test]
    fn a_save_copies_a_linked_file_that_the_saved_session_could_not_open() {
        let dir = Scratch::new("unreachable-link");
        let tone = AudioBuffer { sample_rate: 48_000, channels: vec![(0..48_000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect()] };
        let file = dir.0.join("near.wav");
        let float = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32);
        std::fs::write(&file, craft_audio::encode(&tone, &float).unwrap()).unwrap();
        for (rate, copy) in [(48_000, false), (44_100, false), (48_000, true)] {
            let mut e = Engine::default();
            let s = e.session_mut();
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            // The file on the share has its own rate and counts its length at it.
            for (name, path, rate) in [("away", r"\\studio-nas\loops\away.wav".into(), rate), ("near", file.to_string_lossy().into_owned(), 48_000)] {
                let id = add_source(s, name, tone.clone(), None, FileFormat::Wav);
                let src = s.sources.last_mut().unwrap();
                (src.path, src.unsaved, src.reference.external) = (path, false, true);
                (src.sample_rate, src.frames) = (rate, u64::from(rate));
                let clip = s.new_clip_id();
                crate::edit::place_clip(s, t, Clip::audio(clip, name, id, 0, 0, 24_000));
            }
            let path = dir.0.join(format!("Song {rate} {copy}/Song.scraft")).to_string_lossy().into_owned();
            if copy {
                save_session_copy(&mut e, &path).unwrap();
                assert!(linked(&e.session().sources[0]), "the open session keeps its link");
            } else {
                save_session(&mut e, &path).unwrap();
            }
            let again = reopen(&path);
            let [away, near] = &again.session().sources[..] else { panic!("two sources") };
            assert!(!linked(away) && linked(near), "only the file the session can't open is copied");
            assert_eq!(again.session().pool.get(away.id).expect("its audio is back").buffer.channels, tone.channels);
        }
    }

    /// A linked file that has to be copied but can't be read any more, as its drive is gone, keeps its link
    /// and is named. The rest is saved. A copy that can't be written stops the save.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_save_keeps_the_link_of_a_file_it_can_not_read_any_more() {
        let dir = Scratch::new("unreadable-link");
        let long = long_takes(&dir, 2, 96 * soundcraft_mix::STREAM_BLOCK);
        let _threshold = StreamThreshold::set(1 << 20);
        let share = r"\\studio-nas\loops\away.wav";
        for copy in [false, true] {
            let mut e = reopen(&long);
            let played = dir.0.join("Long").join(&e.session().sources[0].path);
            let away = &mut e.session_mut().sources[0];
            (away.path, away.unsaved, away.reference.external) = (share.into(), false, true);
            let save = |e: &mut Engine, name: &str| {
                let path = dir.0.join(format!("{name} {copy}/Song.scraft")).to_string_lossy().into_owned();
                // A share's path is only absolute on Windows: elsewhere it would be looked up in this folder.
                e.session_mut().folder = None;
                let id = if copy { "session.save_copy" } else { "session.save_as" };
                (path.clone(), e.execute(id, &json!({"path": path})))
            };
            // The folder takes no files: the audio can be read, its copy can't be written. The other file is a link that
            // works, so only that copy is to be written.
            #[cfg(unix)]
            {
                let near = e.session().sources[1].clone();
                let here = dir.0.join("Long").join(&near.path).to_string_lossy().into_owned();
                let src = &mut e.session_mut().sources[1];
                (src.path, src.reference.external) = (here, true);
                let folder = dir.0.join(format!("Full {copy}/Audio Files"));
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::set_permissions(&folder, std::os::unix::fs::PermissionsExt::from_mode(0o555)).unwrap();
                // Root can write there all the same.
                if std::fs::write(folder.join("try"), "").is_err() {
                    let (path, refused) = save(&mut e, "Full");
                    assert!(refused.is_err() && !Path::new(&path).exists(), "{refused:?}");
                }
                e.session_mut().sources[1] = near;
            }

            let whole = std::fs::read(&played).unwrap();
            std::fs::OpenOptions::new().write(true).open(&played).unwrap().set_len(1 << 16).unwrap();
            let (path, saved) = save(&mut e, "Gone");
            let saved = saved.unwrap();
            assert!(saved["warning"].as_str().is_some_and(|why| why.starts_with(share)), "{saved}");
            let mut again = Engine::default();
            assert_eq!(open_session(&mut again, &path).unwrap().len(), 1, "only that file is missing");
            let away = &again.session().sources[0];
            assert!(linked(away) && away.path == share);

            // The drive is back: the next save copies the file.
            std::fs::write(&played, whole).unwrap();
            let (path, saved) = save(&mut e, "Back");
            assert!(saved.unwrap().get("warning").is_none());
            assert!(!linked(&reopen(&path).session().sources[0]));
        }
    }

    /// Save As copies a long linked file. Undo goes back to a session that still has the link: with the
    /// file there, the next save finds the copy again; with its drive gone, the copy is all there is.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn undo_past_a_save_that_copied_a_link_keeps_its_audio() {
        let dir = Scratch::new("undo-link");
        let long = long_takes(&dir, 2, 96 * soundcraft_mix::STREAM_BLOCK);
        let _threshold = StreamThreshold::set(1 << 20);
        let share = r"\\studio-nas\loops\away.wav";
        let mut e = reopen(&long);
        let played = dir.0.join("Long").join(&e.session().sources[0].path);
        let away = &mut e.session_mut().sources[0];
        (away.path, away.unsaved, away.reference.external) = (share.into(), false, true);
        e.session_mut().folder = None;
        let track = e.session().tracks[0].id.0;
        for db in [-3.0, -6.0] {
            e.execute("mix.volume", &json!({"track": track, "db": db})).unwrap();
        }
        let path = dir.0.join("New/Song.scraft").to_string_lossy().into_owned();
        let files = || std::fs::read_dir(dir.0.join("New/Audio Files")).unwrap().count();
        let mut seen = Vec::new();
        for gone in [None, Some(false), Some(true)] {
            if let Some(gone) = gone {
                assert!(e.undo());
                if gone {
                    std::fs::OpenOptions::new().write(true).open(&played).unwrap().set_len(1 << 16).unwrap();
                }
            }
            let saved = e.execute("session.save_as", &json!({"path": path, "replace": true})).unwrap();
            let mut again = Engine::default();
            let missing = open_session(&mut again, &path).unwrap().len();
            seen.push((saved.get("warning").is_some(), files(), missing));
        }
        assert_eq!(seen, [(false, 2, 0); 3], "(warned, files in Audio Files, missing when opened again)");
    }

    /// Save As copies a linked file into the new folder. After Undo, saving back into the old folder must not
    /// take a file of the same name there for that copy.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn undo_and_a_save_into_the_old_folder_keep_the_audio_of_a_copied_link() {
        let dir = Scratch::new("undo-link-back");
        let song = |folder: &str| dir.0.join(folder).join("Song.scraft").to_string_lossy().into_owned();
        let tone = |level: f32| AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 24_000]] };
        let mut e = Engine::default();
        let s = e.session_mut();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let id = add_source(s, "away", tone(0.5), None, FileFormat::Wav);
        let src = s.sources.last_mut().unwrap();
        (src.path, src.unsaved, src.reference.external) = (r"\\studio-nas\loops\away.wav".into(), false, true);
        let clip = s.new_clip_id();
        crate::edit::place_clip(s, t, Clip::audio(clip, "away", id, 0, 0, 24_000));
        // The old folder holds another recording with that name, and the session there keeps the link.
        let audio = dir.0.join("Old/Audio Files");
        std::fs::create_dir_all(&audio).unwrap();
        let float = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32);
        std::fs::write(audio.join("away.wav"), craft_audio::encode(&tone(0.1), &float).unwrap()).unwrap();
        e.session_mut().folder = Some(dir.0.join("Old"));
        for db in [-3.0, -6.0] {
            e.execute("mix.volume", &json!({"track": t.0, "db": db})).unwrap();
        }
        // Away from Windows a network path doesn't count as a full one, so Save As only takes it without a folder.
        e.session_mut().folder = None;
        for (folder, undo) in [("New", false), ("Old", true), ("New", true)] {
            if undo {
                assert!(e.undo());
            }
            e.execute("session.save_as", &json!({"path": song(folder), "replace": true})).unwrap();
            let again = reopen(&song(folder));
            assert_eq!(again.session().pool.get(id).map(|a| a.buffer.channels[0][0]), Some(0.5), "saved into {folder}");
        }
        assert_eq!(std::fs::read_dir(dir.0.join("New/Audio Files")).unwrap().count(), 1, "the copy there is used again");
    }

    /// Save As has put a long linked recording into the new folder. After Undo an autosave names that file, as it does
    /// before, and doesn't read it whole to write it once more.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_autosave_after_undo_writes_no_second_copy_of_a_copied_link() {
        let dir = Scratch::new("undo-link-autosave");
        let long = long_takes(&dir, 1, 96 * soundcraft_mix::STREAM_BLOCK);
        let _threshold = StreamThreshold::set(1 << 20);
        let mut e = reopen(&long);
        let away = &mut e.session_mut().sources[0];
        (away.path, away.unsaved, away.reference.external) = (r"\\studio-nas\loops\away.wav".into(), false, true);
        e.session_mut().folder = None;
        let (track, id) = (e.session().tracks[0].id.0, e.session().sources[0].id);
        e.execute("mix.volume", &json!({"track": track, "db": -3.0})).unwrap();
        e.execute("session.save_as", &json!({"path": dir.0.join("New/Song.scraft")})).unwrap();
        // Later than the session file by its time stamp too.
        std::thread::sleep(std::time::Duration::from_millis(50));
        let mut seen = Vec::new();
        for undo in [false, true] {
            assert!(!undo || e.undo());
            let root = dir.0.join(format!("Autosave {undo}"));
            let autosaver = crate::autosave::Autosaver::new(root.clone());
            autosaver.write(e.session_arc(), e.path.clone(), None);
            drop(autosaver);
            let left = crate::autosave::leftovers(&root).remove(0);
            let copies = std::fs::read_dir(left.dir.join("Audio Files"));
            let bytes: u64 = copies.map_or(0, |files| files.map(|f| f.unwrap().metadata().unwrap().len()).sum());
            let read = soundcraft_mix::streamed(e.session().pool.get(id).unwrap()).unwrap().whole_reads();
            let missing = crate::autosave::recover(&mut Engine::default(), &left).unwrap().len();
            seen.push((bytes, read, missing));
        }
        assert_eq!(seen, [(0, 0, 0); 2], "(bytes copied, times read whole, missing after Recover), before and after Undo");
    }

    /// The copy of a linked file is moved away with its folder, and a later save there gives its name to other audio.
    /// The sessions from before the copy, which name it by its full path, keep their own audio.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn undo_past_a_copied_link_does_not_take_a_later_file_of_its_name() {
        let dir = Scratch::new("undo-link-moved");
        let song = |folder: &str| dir.0.join(folder).join("Song.scraft").to_string_lossy().into_owned();
        let place = |e: &mut Engine, level: f32| {
            let s = e.session_mut();
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 24_000]] };
            let id = add_source(s, "away", audio, None, FileFormat::Wav);
            let clip = s.new_clip_id();
            crate::edit::place_clip(s, t, Clip::audio(clip, "away", id, 0, 0, 24_000));
            (t, id)
        };
        let mut e = Engine::default();
        let (track, id) = place(&mut e, 0.5);
        let src = &mut e.session_mut().sources[0];
        (src.path, src.unsaved, src.reference.external) = (r"\\studio-nas\loops\away.wav".into(), false, true);
        e.execute("mix.volume", &json!({"track": track.0, "db": -3.0})).unwrap();
        e.execute("session.save_as", &json!({"path": song("New")})).unwrap();
        e.execute("clip.clear", &json!({"sources": [id.0], "with_clips": true})).unwrap();
        std::fs::rename(dir.0.join("New/Audio Files"), dir.0.join("Moved")).unwrap();
        place(&mut e, 0.1);
        e.execute("session.save", &json!({})).unwrap();
        assert!(dir.0.join("New/Audio Files/away.wav").exists(), "the name was free for the other audio");
        // Past the first change, to a session from before Save As.
        assert!(e.undo() && e.undo());
        for folder in ["New", "Old"] {
            e.execute("session.save_as", &json!({"path": song(folder), "replace": true})).unwrap();
            let again = reopen(&song(folder));
            assert_eq!(again.session().pool.get(id).map(|a| a.buffer.channels[0][0]), Some(0.5), "saved into {folder}");
        }
    }

    /// A linked file that lost its end since the session was opened (a copy to its share stopped halfway) is
    /// not saved as a file that goes silent there: its link stays and is named.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_save_does_not_copy_a_linked_file_that_was_cut_short() {
        let dir = Scratch::new("cut-link");
        let _threshold = StreamThreshold::set(1 << 20);
        let long = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 96 * soundcraft_mix::STREAM_BLOCK]] };
        let bytes = craft_audio::encode(&long, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap();
        let file = dir.0.join("long.wav");
        let song = dir.0.join("Song/Song.scraft").to_string_lossy().into_owned();
        std::fs::write(&file, &bytes).unwrap();
        let mut e = Engine::default();
        e.execute("session.save_as", &json!({"path": song})).unwrap();
        e.execute("file.import_audio", &json!({"paths": [file.to_string_lossy()], "link": true})).unwrap();
        e.execute("session.save", &json!({})).unwrap();

        for lost in [4, bytes.len() / 2] {
            std::fs::write(&file, &bytes).unwrap();
            let mut e = reopen(&song);
            let share = r"\\studio-nas\loops\long.wav";
            e.session_mut().sources[0].path = share.into();
            e.session_mut().folder = None;
            std::fs::OpenOptions::new().write(true).open(&file).unwrap().set_len((bytes.len() - lost) as u64).unwrap();
            let path = dir.0.join(format!("Cut {lost}/Song.scraft"));
            let saved = e.execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();
            assert!(saved["warning"].as_str().is_some_and(|why| why.starts_with(share)), "{lost} bytes lost: {saved}");
            assert!(linked(&e.session().sources[0]));
        }
    }

    #[test]
    fn a_linked_sampler_sample_stays_in_memory_when_a_session_reopens() {
        let dir = Scratch::new("stream-linked-sampler");
        let path = long_takes(&dir, 1, 4 * soundcraft_mix::STREAM_BLOCK);
        let mut e = reopen(&path);
        e.execute("track.new", &json!({"kind": "instrument", "format": "stereo"})).unwrap();
        let t = e.session().tracks.last().unwrap().id;
        let tone = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 48_000]] };
        let bytes = craft_audio::encode(&tone, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap();
        let file = dir.0.join("tone.wav");
        std::fs::write(&file, &bytes).unwrap();
        crate::io::load_sampler_bytes(&mut e, t, "tone.wav", &bytes).unwrap();
        let id = e.session().track(t).unwrap().instrument.as_ref().and_then(|i| i.sample).unwrap();
        let src = e.session_mut().sources.iter_mut().find(|x| x.id == id).unwrap();
        (src.path, src.reference.external, src.unsaved) = (file.to_string_lossy().into_owned(), true, false);
        save_session(&mut e, &path).unwrap();

        let _threshold = StreamThreshold::set(1 << 10);
        let back = reopen(&path);
        let id = back.session().track(t).unwrap().instrument.as_ref().and_then(|i| i.sample).unwrap();
        let sample = back.session().pool.get(id).unwrap();
        assert!(soundcraft_mix::streamed(sample).is_none() && sample.frames() == 48_000, "the sampler reads its sample directly");
    }

    #[test]
    fn an_ordinary_save_keeps_the_streamed_take_that_was_opened() {
        let dir = Scratch::new("stream-save");
        let frames = 96 * soundcraft_mix::STREAM_BLOCK;
        let path = long_takes(&dir, 1, frames);
        let range = Range::new(0, frames as i64);
        let want = soundcraft_mix::render_range(reopen(&path).session(), range, 1_024);
        let _threshold = StreamThreshold::set(1 << 20);
        let mut e = reopen(&path);
        let file = soundcraft_mix::streamed(e.session().pool.get(e.session().sources[0].id).unwrap()).unwrap().path().to_path_buf();
        // Another program writes a new file over the take (a new file renamed into place).
        let silence = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; frames]; 2] };
        let bytes = craft_audio::encode(&silence, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap();
        let tmp = file.with_extension("new");
        std::fs::write(&tmp, bytes).unwrap();
        std::fs::rename(&tmp, &file).unwrap();
        save_session(&mut e, &path).unwrap();
        assert_eq!(soundcraft_mix::render_range(e.session(), range, 1_024), want, "the open take still plays");
    }

    #[test]
    fn saving_never_replaces_audio_of_another_session() {
        let dir = std::env::temp_dir().join(format!("soundcraft-no-replace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = |p: &str| dir.join(p).to_string_lossy().into_owned();
        save_session(&mut with_take(0.5), &path("A/A.scraft")).unwrap();
        save_session(&mut with_take(-0.25), &path("A/A v2.scraft")).unwrap();
        save_session(&mut with_take(0.75), &path("B/B.scraft")).unwrap();
        save_session(&mut reopen(&path("B/B.scraft")), &path("A/B.scraft")).unwrap();
        let levels = ["A/A.scraft", "A/A v2.scraft", "B/B.scraft", "A/B.scraft"].map(|p| {
            let r = reopen(&path(p));
            r.session().pool.get(r.session().sources[0].id).unwrap().buffer.channels[0][0]
        });
        assert_eq!(levels, [0.5, -0.25, 0.75, 0.75]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn consolidating_twice_keeps_both_renders() {
        let dir = std::env::temp_dir().join(format!("soundcraft-consolidate-twice-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Song.scraft").to_string_lossy().into_owned();
        let mut e = crate::demo::demo_engine();
        let kick = e.session().track_by_name("Kick").unwrap().id;
        let end = e.session().content_end();
        let render = |e: &Engine| soundcraft_mix::render_clips(e.session(), kick, Range::new(0, end));
        e.execute("edit.consolidate", &json!({"tracks": [kick.0], "start": 500_000, "end": 560_000})).unwrap();
        save_session(&mut e, &path).unwrap();
        e.execute("edit.consolidate", &json!({"tracks": [kick.0], "start": 1_400_000, "end": 1_500_000})).unwrap();
        save_session(&mut e, &path).unwrap();
        assert!(render(&reopen(&path)) == render(&e));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_after_undo_reuses_the_saved_audio() {
        let dir = std::env::temp_dir().join(format!("soundcraft-undo-resave-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Song.scraft").to_string_lossy().into_owned();
        let mut e = with_take(0.5);
        e.execute("track.new", &json!({})).unwrap();
        assert_eq!(save_session(&mut e, &path).unwrap(), 1);
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(save_session(&mut e, &path).unwrap(), 0);
        assert_eq!(std::fs::read_dir(dir.join("Audio Files")).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_audio_is_trusted_only_in_the_folder_it_was_saved_in() {
        let dir = std::env::temp_dir().join(format!("soundcraft-own-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = |p: &str| dir.join(p).to_string_lossy().into_owned();
        let level = |r: &Engine| r.session().pool.get(r.session().sources[0].id).unwrap().buffer.channels[0][0];
        save_session(&mut with_take(-0.25), &path("B/Other.scraft")).unwrap();
        let mut e = with_take(0.5);
        save_session(&mut e, &path("A/A.scraft")).unwrap();
        e.execute("track.new", &json!({})).unwrap();
        save_session(&mut e, &path("B/B.scraft")).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        e.execute("session.save", &json!({})).unwrap();
        assert_eq!(level(&reopen(&path("B/B.scraft"))), 0.5);
        e.execute("session.save_copy", &json!({"path": path("A/Copy.scraft")})).unwrap();
        e.execute("session.save", &json!({})).unwrap();
        assert_eq!(level(&reopen(&path("B/B.scraft"))), 0.5);
        std::fs::remove_file(dir.join("A/Audio Files/Audio 1_02.wav")).unwrap();
        let mut missing = Engine::default();
        open_session(&mut missing, path("A/A.scraft")).unwrap();
        save_session(&mut missing, &path("B/Moved.scraft")).unwrap();
        let mut r = Engine::default();
        assert_eq!(
            open_session(&mut r, path("B/Moved.scraft")).unwrap(),
            vec![dir.join("A").join("Audio Files").join("Audio 1_02.wav").display().to_string()]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_over_another_session_needs_replace() {
        let dir = std::env::temp_dir().join(format!("soundcraft-replace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Song.scraft").to_string_lossy().into_owned();
        let mut first = with_take(0.5);
        first.execute("session.save_as", &json!({"path": path})).unwrap();
        first.execute("session.save", &json!({})).unwrap();
        first.execute("session.save_as", &json!({"path": dir.join("Song")})).unwrap();
        assert!(first.execute("session.save_template", &json!({"path": path})).is_err());
        let mut second = with_take(-0.25);
        let track = second.session().tracks[0].id.0;
        for id in ["session.save", "session.save_as", "session.save_copy", "session.save_template", "file.export_selected_tracks_as_session"] {
            let err = second.execute(id, &json!({"path": path, "tracks": [track]})).unwrap_err();
            assert!(err.to_string().contains("`replace: true`"), "{id}: {err}");
        }
        assert_eq!(std::fs::read_dir(dir.join("Audio Files")).unwrap().count(), 1);
        Engine::default().execute("session.save_as", &json!({"path": dir.join("New/New.scraft")})).unwrap();
        std::fs::copy(&path, dir.join("Song")).unwrap();
        let mut bare = Engine::default();
        open_session(&mut bare, dir.join("Song")).unwrap();
        bare.execute("session.save", &json!({})).unwrap();
        second.execute("session.save_as", &json!({"path": path, "replace": true})).unwrap();
        let r = reopen(&path);
        assert_eq!(r.session().pool.get(r.session().sources[0].id).unwrap().buffer.channels[0][0], -0.25);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_keeps_the_last_ten_versions_as_backups() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Song.scraft");
        let mut e = Engine::default();
        let mut versions = Vec::new();
        for i in 0..12 {
            e.execute("track.new", &json!({"name": format!("T{i}")})).unwrap();
            save_session(&mut e, &path.to_string_lossy()).unwrap();
            save_session(&mut e, &path.to_string_lossy()).unwrap();
            versions.push(std::fs::read(&path).unwrap());
        }
        let backup = |n: usize| std::fs::read(dir.join(format!("Backups/Song backup {n}.scraft"))).ok();
        assert_eq!(std::fs::read_dir(dir.join("Backups")).unwrap().count(), 10);
        assert_eq!((backup(1), backup(2), backup(11)), (None, Some(versions[1].clone()), Some(versions[10].clone())));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A backup read on a worker thread and handed over is still a backup: Save must not write over it.
    #[test]
    fn a_backup_read_ahead_is_not_saved_over() {
        let dir = Scratch::new("backup-read-ahead");
        let path = dir.0.join("Song.scraft");
        let mut e = with_take(0.5);
        save_session(&mut e, &path.to_string_lossy()).unwrap();
        e.execute("track.new", &json!({"name": "Later"})).unwrap();
        save_session(&mut e, &path.to_string_lossy()).unwrap();
        let backup = dir.0.join("Backups/Song backup 1.scraft");
        let kept = std::fs::read(&backup).unwrap();

        let mut b = Engine::default();
        let read = crate::io::OpenRequest::new(&b, &backup).read(&OpenProgress::default()).unwrap();
        b.offer_session(read);
        b.execute("session.open", &json!({"path": backup})).unwrap();
        assert_eq!(b.session().pool.get(b.session().sources[0].id).unwrap().buffer.channels[0][0], 0.5);
        b.execute("track.new", &json!({"name": "Mine"})).unwrap();
        assert!(b.execute("session.save", &json!({})).is_err(), "Save asks for a place");
        assert_eq!(std::fs::read(&backup).unwrap(), kept);
    }

    /// The waveforms of a backup's takes are the session's own: loaded from its folder, and none is saved in `Backups/`.
    #[test]
    fn a_backup_uses_the_sessions_overviews() {
        let dir = Scratch::new("backup-overviews");
        let path = long_takes(&dir, 1, 5 * soundcraft_mix::STREAM_BLOCK);
        let _threshold = StreamThreshold::set(1 << 10);
        let mut e = reopen(&path);
        assert_eq!(loaded(&e), [false]);
        e.execute("track.new", &json!({"name": "Later"})).unwrap();
        save_session(&mut e, &path).unwrap();
        let backups = dir.0.join("Long/Backups");
        let backup = backups.join("Long backup 1.scraft").to_string_lossy().into_owned();
        let read = crate::io::OpenRequest::new(&e, &backup).read(&OpenProgress::default()).unwrap();
        let mut ahead = Engine::default();
        ahead.offer_session(read);
        ahead.execute("session.open", &json!({"path": backup})).unwrap();
        for b in [reopen(&backup), ahead] {
            assert_eq!(loaded(&b), [true]);
        }
        assert_eq!(peak_files(&backups), Vec::<PathBuf>::new());
    }

    /// Opened where it lies, a backup plays the session's audio. Saving it needs a place of its own:
    /// nothing is written over it or beside it.
    #[test]
    fn a_backup_opens_with_the_sessions_audio_and_is_not_saved_over() {
        let dir = std::env::temp_dir().join(format!("soundcraft-open-backup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Song.scraft");
        let mut e = with_take(0.5);
        save_session(&mut e, &path.to_string_lossy()).unwrap();
        e.execute("track.new", &json!({"name": "Later"})).unwrap();
        save_session(&mut e, &path.to_string_lossy()).unwrap();
        let backup = dir.join("Backups/Song backup 1.scraft");
        let kept = std::fs::read(&backup).unwrap();
        let level = |e: &Engine| e.session().pool.get(e.session().sources[0].id).unwrap().buffer.channels[0][0];

        let mut b = Engine::default();
        assert!(backup_original(&dir.join("backups/song BACKUP 1.scraft"), e.session()).is_some(), "opened by another case");
        assert_eq!(open_session(&mut b, &backup).unwrap(), Vec::<String>::new());
        assert_eq!(level(&b), 0.5);
        assert!(!b.is_dirty());
        assert!(b.execute("session.save", &json!({})).is_err(), "Save asks for a place");
        let own = dir.join("Earlier/Earlier.scraft");
        b.execute("session.save_as", &json!({"path": own})).unwrap();
        assert_eq!(level(&reopen(&own.to_string_lossy())), 0.5);
        assert_eq!(std::fs::read(&backup).unwrap(), kept);
        assert_eq!(std::fs::read_dir(dir.join("Backups")).unwrap().count(), 1);

        let mut other = Engine::default();
        let imported = other.execute("file.import_session_data", &json!({"path": backup})).unwrap();
        assert_eq!(imported["missing"], json!([]), "{imported}");

        // The original renamed outside SoundCraft: its backups have the older name in them.
        let renamed = dir.join("Backups/Tune backup 1.scraft");
        std::fs::copy(&backup, &renamed).unwrap();
        assert!(open_session(&mut Engine::default(), &renamed).is_ok_and(|missing| !missing.is_empty()), "no Tune.scraft: a session of its own");
        std::fs::copy(&path, dir.join("Tune.scraft")).unwrap();
        let mut t = Engine::default();
        assert_eq!(open_session(&mut t, &renamed).unwrap(), Vec::<String>::new());
        assert!(t.path.is_none());

        // Saved in `Backups/` on purpose, a session has its audio beside it and stays where it is.
        b.execute("session.save_as", &json!({"path": backup, "replace": true})).unwrap();
        let mut c = Engine::default();
        assert_eq!(open_session(&mut c, &backup).unwrap(), Vec::<String>::new());
        assert!(c.path.is_some());

        // It isn't one of the session's backups either, so later saves don't clear it away.
        for n in 0..12 {
            e.execute("track.new", &json!({"name": format!("Edit {n}")})).unwrap();
            save_session(&mut e, &path.to_string_lossy()).unwrap();
        }
        assert!(backup.is_file(), "deleted as an old backup");
        assert!(!dir.join("Backups/Song backup 2.scraft").exists(), "the session's own old backups still go");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What can't be read may be the user's own session: it stays when old backups are cleared.
    #[test]
    fn files_in_backups_that_cannot_be_read_are_kept() {
        let dir = Scratch::new("backups-unread");
        let backups = dir.0.join("Backups");
        let (large, newer) = (backups.join("Song backup 1.scraft"), backups.join("Song backup 2.scraft"));
        let mut own = Engine::default();
        for n in 0..60 {
            own.execute("track.new", &json!({"name": format!("Mine {n}")})).unwrap();
        }
        save_session(&mut own, &large.to_string_lossy()).unwrap();
        std::fs::write(&newer, json!({"format_version": u32::MAX, "name": "Song backup 2"}).to_string()).unwrap();
        let _limit = crate::io::SessionLimit::set(std::fs::metadata(&large).unwrap().len() - 1);

        let mut e = Engine::default();
        for n in 0..14 {
            e.execute("track.new", &json!({"name": format!("Edit {n}")})).unwrap();
            save_session(&mut e, &dir.0.join("Song.scraft").to_string_lossy()).unwrap();
        }
        assert!(!backups.join("Song backup 3.scraft").exists(), "the session's own old backups still go");
        assert!(large.is_file(), "too large to read");
        assert!(newer.is_file(), "saved by a newer version");
    }

    /// The name in a session file can be anything: with a path in it, it is never looked up on the disk.
    #[test]
    fn a_session_name_with_a_path_in_it_is_no_file_name() {
        let dir = Scratch::new("name-with-a-path");
        let backups = dir.0.join("Backups");
        std::fs::create_dir_all(&backups).unwrap();
        let file = backups.join("Song backup 1.scraft");
        std::fs::write(&file, "{}").unwrap();
        assert!(super::super::is_named(&file, "Song backup 1"));
        for name in ["../Backups/Song backup 1".to_owned(), backups.join("Song backup 1").to_string_lossy().into_owned()] {
            assert!(!super::super::is_named(&file, &name), "{name}");
        }
    }

    /// The Mac's panels give a name with its accents split, whatever way it is stored: with the original gone, that is
    /// still a backup's name.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_backup_picked_with_split_accents_opens_without_its_original() {
        let dir = Scratch::new("split-accents");
        let path = dir.0.join("\u{c9}tude.scraft");
        let mut e = with_take(0.5);
        save_session(&mut e, &path.to_string_lossy()).unwrap();
        e.execute("track.new", &json!({"name": "Later"})).unwrap();
        save_session(&mut e, &path.to_string_lossy()).unwrap();
        std::fs::remove_file(&path).unwrap();
        let mut b = Engine::default();
        assert_eq!(open_session(&mut b, dir.0.join("Backups/E\u{301}tude backup 1.scraft")).unwrap(), Vec::<String>::new());
        assert!(b.path.is_none(), "Save would write over the backup");
    }

    /// A session saved over a backup keeps the file's old spelling on a Mac, and is no backup all the same.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_own_session_with_split_accents_is_not_pruned() {
        let dir = Scratch::new("split-accents-own");
        let path = dir.0.join("\u{c9}tude.scraft");
        let mut e = with_take(0.5);
        save_session(&mut e, &path.to_string_lossy()).unwrap();
        e.execute("track.new", &json!({"name": "Later"})).unwrap();
        save_session(&mut e, &path.to_string_lossy()).unwrap();
        let own = dir.0.join("Backups/E\u{301}tude backup 1.scraft");
        save_session(&mut with_take(0.25), &own.to_string_lossy()).unwrap();
        for n in 0..10 {
            e.execute("track.new", &json!({"name": format!("Edit {n}")})).unwrap();
            save_session(&mut e, &path.to_string_lossy()).unwrap();
        }
        assert!(own.is_file(), "deleted as an old backup");
    }

    /// An own session saved over a backup by the panel's spelling, opened by the spelling the disk kept.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_own_session_with_split_accents_keeps_its_own_audio() {
        let dir = Scratch::new("split-accents-disk");
        let path = dir.0.join("\u{c9}tude.scraft");
        let mut e = with_take(0.5);
        save_session(&mut e, &path.to_string_lossy()).unwrap();
        e.execute("track.new", &json!({"name": "Later"})).unwrap();
        save_session(&mut e, &path.to_string_lossy()).unwrap();
        save_session(&mut with_take(0.25), &dir.0.join("Backups/E\u{301}tude backup 1.scraft").to_string_lossy()).unwrap();
        let on_disk = std::fs::read_dir(dir.0.join("Backups")).unwrap().map(|f| f.unwrap().path()).find(|f| f.is_file()).unwrap();
        let mut b = Engine::default();
        let missing = open_session(&mut b, &on_disk).unwrap();
        let level = b.session().pool.get(b.session().sources[0].id).map(|a| a.buffer.channels[0][0]);
        assert_eq!((missing, level, b.path.is_some()), (Vec::<String>::new(), Some(0.25), true), "{on_disk:?}");
    }

    /// The contents of every backup of `Song.scraft` in `dir` (every file in `Backups/`), sorted.
    fn backup_contents(dir: &std::path::Path) -> Vec<Vec<u8>> {
        let mut found: Vec<Vec<u8>> = std::fs::read_dir(dir.join("Backups"))
            .unwrap()
            .flatten()
            .filter(|f| f.path().is_file())
            .map(|f| std::fs::read(f.path()).unwrap())
            .collect();
        found.sort();
        found
    }

    /// #917 review: whatever numbers the backups get, after every save exactly the ten most
    /// recent versions remain, even long after the first ten names were reused.
    #[test]
    fn every_save_keeps_exactly_the_ten_most_recent_versions() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-recent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Song.scraft");
        let mut replaced: Vec<Vec<u8>> = Vec::new();
        for i in 0..30 {
            let version = format!("version {i}").into_bytes();
            std::fs::write(&path, &version).unwrap();
            back_up(&path);
            replaced.push(version);
            let mut newest: Vec<Vec<u8>> = replaced.iter().rev().take(10).cloned().collect();
            newest.sort();
            assert_eq!(backup_contents(&dir), newest, "after save {i}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #917 review: numbering that reaches the top of the recognised range starts again from 1
    /// rather than giving up, and still keeps the ten most recent versions.
    #[test]
    fn backup_numbers_wrap_around_instead_of_running_out() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-wrap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Backups")).unwrap();
        let path = dir.join("Song.scraft");
        let mut replaced: Vec<Vec<u8>> = Vec::new();
        for n in BACKUP_RUN_LIMIT - 4..=BACKUP_RUN_LIMIT {
            let version = format!("old {n}").into_bytes();
            std::fs::write(dir.join(format!("Backups/Song backup {n}.scraft")), &version).unwrap();
            replaced.push(version);
        }
        for i in 0..12 {
            let version = format!("version {i}").into_bytes();
            std::fs::write(&path, &version).unwrap();
            back_up(&path);
            replaced.push(version);
            let mut newest: Vec<Vec<u8>> = replaced.iter().rev().take(10).cloned().collect();
            newest.sort();
            assert_eq!(backup_contents(&dir), newest, "after save {i}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A history from before backups wrapped can have a gap: backups 1 to 9 and one far above them
    /// (restored from an archive, say). The highest is the newest, so a save keeps it and numbers on
    /// from it.
    #[test]
    fn a_sparse_older_history_keeps_its_newest_backup() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-sparse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Backups")).unwrap();
        let path = dir.join("Song.scraft");
        let mut replaced: Vec<Vec<u8>> = Vec::new();
        for n in (1..=9).chain([500_010]) {
            let version = format!("old {n}").into_bytes();
            std::fs::write(dir.join(format!("Backups/Song backup {n}.scraft")), &version).unwrap();
            replaced.push(version);
        }
        for i in 0..12 {
            let version = format!("version {i}").into_bytes();
            std::fs::write(&path, &version).unwrap();
            back_up(&path);
            replaced.push(version);
            let mut newest: Vec<Vec<u8>> = replaced.iter().rev().take(10).cloned().collect();
            newest.sort();
            assert_eq!(backup_contents(&dir), newest, "after save {i}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A folder named like a backup is not one: it can't be pruned, so it must not take one of the
    /// ten places or make the numbering look wrapped. Every save still keeps the ten most recent
    /// versions, and the folder is left alone.
    #[test]
    fn a_folder_named_like_a_backup_does_not_take_a_place() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let planted = dir.join(format!("Backups/Song backup {}.scraft", BACKUP_RUN_LIMIT));
        std::fs::create_dir_all(&planted).unwrap();
        // One at a number the saves would otherwise use, too.
        std::fs::create_dir_all(dir.join("Backups/Song backup 2.scraft")).unwrap();
        let path = dir.join("Song.scraft");
        let mut replaced: Vec<Vec<u8>> = Vec::new();
        for i in 0..14 {
            let version = format!("version {i}").into_bytes();
            std::fs::write(&path, &version).unwrap();
            back_up(&path);
            replaced.push(version);
            let mut newest: Vec<Vec<u8>> = replaced.iter().rev().take(10).cloned().collect();
            newest.sort();
            let mut found: Vec<Vec<u8>> = std::fs::read_dir(dir.join("Backups"))
                .unwrap()
                .flatten()
                .filter(|f| f.path().is_file())
                .map(|f| std::fs::read(f.path()).unwrap())
                .collect();
            found.sort();
            assert_eq!(found, newest, "after save {i}");
        }
        assert!(planted.is_dir(), "the folder is left alone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Writes backup `n` of `Song.scraft` in `dir` holding `version`, last modified `hours_ago`.
    fn old_backup(dir: &std::path::Path, n: u32, version: &[u8], hours_ago: u64) {
        let file = dir.join(format!("Backups/Song backup {n}.scraft"));
        std::fs::write(&file, version).unwrap();
        let when = std::time::SystemTime::now() - std::time::Duration::from_secs(hours_ago * 3600);
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(when).unwrap();
    }

    /// Backups copied in from another project can sit at the top of the range without a million
    /// saves. They are older than this project's own backups, so they are the ones pruned, and
    /// every save keeps the ten most recent versions.
    #[test]
    fn backups_copied_in_at_the_top_of_the_range_are_pruned_as_the_oldest() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-copied-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Backups")).unwrap();
        let mut replaced: Vec<Vec<u8>> = Vec::new();
        for n in BACKUP_RUN_LIMIT - 1..=BACKUP_RUN_LIMIT {
            let version = format!("copied {n}").into_bytes();
            old_backup(&dir, n, &version, 1000);
            replaced.push(version);
        }
        for n in 20..=29 {
            let version = format!("ours {n}").into_bytes();
            old_backup(&dir, n, &version, u64::from(40 - n));
            replaced.push(version);
        }
        let path = dir.join("Song.scraft");
        for i in 0..12 {
            let version = format!("version {i}").into_bytes();
            std::fs::write(&path, &version).unwrap();
            back_up(&path);
            replaced.push(version);
            let mut newest: Vec<Vec<u8>> = replaced.iter().rev().take(10).cloned().collect();
            newest.sort();
            assert_eq!(backup_contents(&dir), newest, "after save {i}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Ten backups dated far in the future (planted, or left by a clock that was later set back)
    /// used to sort as the newest for good, so each real save pruned the save before it. A time in
    /// the future is not trusted: those backups rank below every real one and are pruned first.
    #[test]
    fn backups_dated_in_the_future_never_outrank_a_real_save() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-future-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Backups")).unwrap();
        let mut replaced: Vec<Vec<u8>> = Vec::new();
        let ahead = std::time::SystemTime::now() + std::time::Duration::from_secs(1000 * 3600);
        for n in 1..=10 {
            let version = format!("future {n}").into_bytes();
            let file = dir.join(format!("Backups/Song backup {n}.scraft"));
            std::fs::write(&file, &version).unwrap();
            std::fs::File::options().write(true).open(&file).unwrap().set_modified(ahead).unwrap();
            replaced.push(version);
        }
        let path = dir.join("Song.scraft");
        for i in 0..12 {
            let version = format!("version {i}").into_bytes();
            std::fs::write(&path, &version).unwrap();
            back_up(&path);
            replaced.push(version);
            let mut newest: Vec<Vec<u8>> = replaced.iter().rev().take(10).cloned().collect();
            newest.sort();
            assert_eq!(backup_contents(&dir), newest, "after save {i}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Sets every file in `dir`'s `Backups/` to the same modification time, as on a file system
    /// whose times are too coarse to tell saves apart (or that keeps none).
    fn same_time_for_all_backups(dir: &std::path::Path) {
        let when = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        for f in std::fs::read_dir(dir.join("Backups")).unwrap().flatten().filter(|f| f.path().is_file()) {
            std::fs::File::options().write(true).open(f.path()).unwrap().set_modified(when).unwrap();
        }
    }

    /// When times can't tell backups apart, the numbering does. After a wrap, a name the saves had
    /// to step over and that is later freed leaves a gap in the run from 1: the backups past the gap
    /// are still newer than the ones before the wrap, so those are the ones pruned.
    #[test]
    fn a_freed_name_after_a_wrap_keeps_the_numbering_in_order() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-wrap-gap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let held = dir.join("Backups/Song backup 2.scraft");
        std::fs::create_dir_all(&held).unwrap();
        let mut replaced: Vec<Vec<u8>> = Vec::new();
        for n in BACKUP_RUN_LIMIT - 9..=BACKUP_RUN_LIMIT {
            let version = format!("old {n}").into_bytes();
            std::fs::write(dir.join(format!("Backups/Song backup {n}.scraft")), &version).unwrap();
            replaced.push(version);
        }
        same_time_for_all_backups(&dir);
        let path = dir.join("Song.scraft");
        for i in 0..12 {
            if i == 2 {
                std::fs::remove_dir(&held).unwrap();
            }
            let version = format!("version {i}").into_bytes();
            std::fs::write(&path, &version).unwrap();
            back_up(&path);
            same_time_for_all_backups(&dir);
            replaced.push(version);
            let mut newest: Vec<Vec<u8>> = replaced.iter().rev().take(10).cloned().collect();
            newest.sort();
            assert_eq!(backup_contents(&dir), newest, "after save {i}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// When times can't tell backups apart and a folder holds the last number, the saves step past
    /// it and wrap to 1. That run is still the newest: each save keeps the ten most recent versions
    /// rather than pruning the backup it just wrote, and the folder is left alone.
    #[test]
    fn a_wrap_past_a_folder_at_the_last_number_keeps_the_numbering_in_order() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-wrap-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let held = dir.join(format!("Backups/Song backup {BACKUP_RUN_LIMIT}.scraft"));
        std::fs::create_dir_all(&held).unwrap();
        let mut replaced: Vec<Vec<u8>> = Vec::new();
        for n in BACKUP_RUN_LIMIT - 10..BACKUP_RUN_LIMIT {
            let version = format!("old {n}").into_bytes();
            std::fs::write(dir.join(format!("Backups/Song backup {n}.scraft")), &version).unwrap();
            replaced.push(version);
        }
        same_time_for_all_backups(&dir);
        let path = dir.join("Song.scraft");
        for i in 0..12 {
            let version = format!("version {i}").into_bytes();
            std::fs::write(&path, &version).unwrap();
            back_up(&path);
            same_time_for_all_backups(&dir);
            replaced.push(version);
            let mut newest: Vec<Vec<u8>> = replaced.iter().rev().take(10).cloned().collect();
            newest.sort();
            assert_eq!(backup_contents(&dir), newest, "after save {i}");
        }
        assert!(held.is_dir(), "the folder is left alone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A session renamed by case only (`song.scraft` to `Song.scraft`): on a volume that ignores
    /// case, the old `song backup 1.scraft` holds the name `Song backup 1.scraft` though the scan
    /// doesn't count it. The save steps past such names instead of giving up, and the old backups
    /// are left as they were. (On a volume that tells case apart nothing collides, and the same
    /// holds; `a_backup_steps_past_a_name_taken_behind_the_scan` covers the stepping on any volume.)
    #[test]
    fn a_session_renamed_by_case_only_still_gets_a_backup() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-case-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let lower = dir.join("song.scraft");
        for i in 0..2 {
            std::fs::write(&lower, format!("lower {i}")).unwrap();
            back_up(&lower);
        }
        let upper = dir.join("Song.scraft");
        std::fs::rename(&lower, &upper).unwrap();
        std::fs::write(&upper, "upper").unwrap();
        back_up(&upper);
        let mut contents: Vec<String> =
            std::fs::read_dir(dir.join("Backups")).unwrap().flatten().map(|f| std::fs::read_to_string(f.path()).unwrap()).collect();
        contents.sort();
        assert_eq!(contents, ["lower 0", "lower 1", "upper"], "the renamed session got its backup and the old ones stayed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A name the scan didn't count can still turn out taken when the copy opens it (a case-only
    /// rename on a volume that ignores case, or an entry made after the scan). The backup steps
    /// past such names to the next free one; any other failure ends it at once, without a retry.
    #[test]
    fn a_backup_steps_past_a_name_taken_behind_the_scan() {
        let none: Vec<(u32, Option<std::time::SystemTime>, ())> = Vec::new();
        let held = [1, 2];
        let mut tried = Vec::new();
        let written = write_backup(&none, &mut std::collections::BTreeSet::new(), |n| {
            tried.push(n);
            if held.contains(&n) { Err(std::io::ErrorKind::AlreadyExists.into()) } else { Ok(()) }
        });
        assert!(written.is_ok(), "{written:?}");
        assert!(tried.iter().all(|n| tried.last() == Some(n) || held.contains(n)), "only held names were stepped past: {tried:?}");
        assert!(!held.contains(tried.last().unwrap()), "the backup landed on a free name: {tried:?}");
        let mut tries = 0;
        let failed = write_backup(&none, &mut std::collections::BTreeSet::new(), |_| {
            tries += 1;
            Err(std::io::ErrorKind::PermissionDenied.into())
        });
        assert!(failed.is_err());
        assert_eq!(tries, 1, "another failure is not retried under the next number");
    }

    /// A file where `Backups/` should go stops the backup with one message, never the save, and is
    /// left alone. Making the folder fails with `AlreadyExists` there, which was once taken for a
    /// held backup name, so every save tried each of the million numbers in turn.
    #[test]
    fn a_file_named_backups_stops_the_backup_at_once() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Backups"), b"not a folder").unwrap();
        let path = dir.join("Song.scraft");
        std::fs::write(&path, b"session").unwrap();
        back_up(&path);
        assert_eq!(std::fs::read(dir.join("Backups")).unwrap(), b"not a folder");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// On a shared folder the file server stamps each file, and its clock can run well ahead of
    /// this machine's. A backup a real save wrote is then dated in this machine's future, but not
    /// past the session file it was copied from, which the same server stamped later. It is never
    /// taken for a planted time and pruned ahead of older backups.
    #[test]
    fn a_file_server_clock_ahead_never_costs_the_newest_backup() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-server-clock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Backups")).unwrap();
        let mut replaced: Vec<Vec<u8>> = Vec::new();
        // Backups from before the project moved to the share, by this machine's clock.
        for n in 1..=9 {
            let version = format!("local {n}").into_bytes();
            old_backup(&dir, n, &version, u64::from(20 - n));
            replaced.push(version);
        }
        let path = dir.join("Song.scraft");
        let server_now = |i: u64| std::time::SystemTime::now() + std::time::Duration::from_secs(3600 + i * 60);
        let stamp = |file: &std::path::Path, when| std::fs::File::options().write(true).open(file).unwrap().set_modified(when).unwrap();
        for i in 0..12 {
            let version = format!("version {i}").into_bytes();
            std::fs::write(&path, &version).unwrap();
            stamp(&path, server_now(2 * i));
            back_up(&path);
            // The server stamps the copy as it writes it.
            let copy = std::fs::read_dir(dir.join("Backups")).unwrap().flatten().find(|f| std::fs::read(f.path()).unwrap() == version).unwrap();
            stamp(&copy.path(), server_now(2 * i + 1));
            replaced.push(version);
            let mut newest: Vec<Vec<u8>> = replaced.iter().rev().take(10).cloned().collect();
            newest.sort();
            assert_eq!(backup_contents(&dir), newest, "after save {i}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `Song backup 010.scraft` parses to 10 but is not the name a save writes. It is not a
    /// backup: a save neither counts nor prunes it, and pruning never deletes the real backup 10
    /// in its place.
    #[test]
    fn a_zero_padded_name_is_not_a_backup_and_never_costs_the_real_one() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-padded-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Backups")).unwrap();
        for n in 1..=10 {
            old_backup(&dir, n, format!("ours {n}").as_bytes(), u64::from(20 - n));
        }
        let padded = dir.join("Backups/Song backup 010.scraft");
        std::fs::write(&padded, b"padded").unwrap();
        let when = std::time::SystemTime::now() - std::time::Duration::from_secs(100 * 3600);
        std::fs::File::options().write(true).open(&padded).unwrap().set_modified(when).unwrap();
        let path = dir.join("Song.scraft");
        std::fs::write(&path, b"version 0").unwrap();
        back_up(&path);
        assert_eq!(std::fs::read(dir.join("Backups/Song backup 10.scraft")).unwrap(), b"ours 10", "the newest backup is kept");
        assert_eq!(std::fs::read(&padded).unwrap(), b"padded", "the padded name is left alone");
        let mut kept: Vec<Vec<u8>> = (2..=10).map(|n| format!("ours {n}").into_bytes()).chain([b"padded".to_vec(), b"version 0".to_vec()]).collect();
        kept.sort();
        assert_eq!(backup_contents(&dir), kept, "the oldest real backup, 1, is the one pruned");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// After numbering wrapped, a folder at the next number with an older backup just past it used
    /// to make every save report the numbers exhausted and write nothing. A save now takes the next
    /// free number, however many names in a row are held.
    #[test]
    fn a_held_name_after_a_wrap_does_not_stop_backups() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-wrap-held-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Backups/Song backup 3.scraft")).unwrap();
        let mut replaced: Vec<Vec<u8>> = Vec::new();
        for (n, hours_ago) in [(4, 50), (5, 49), (BACKUP_RUN_LIMIT, 10), (1, 9), (2, 8)] {
            let version = format!("old {n}").into_bytes();
            old_backup(&dir, n, &version, hours_ago);
            replaced.push(version);
        }
        let path = dir.join("Song.scraft");
        for i in 0..12 {
            let version = format!("version {i}").into_bytes();
            std::fs::write(&path, &version).unwrap();
            back_up(&path);
            replaced.push(version);
            let mut newest: Vec<Vec<u8>> = replaced.iter().rev().take(10).cloned().collect();
            newest.sort();
            let mut found: Vec<Vec<u8>> = std::fs::read_dir(dir.join("Backups"))
                .unwrap()
                .flatten()
                .filter(|f| f.path().is_file())
                .map(|f| std::fs::read(f.path()).unwrap())
                .collect();
            found.sort();
            assert_eq!(found, newest, "after save {i}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A `Backups/` that is a link to a folder elsewhere gets no backup and no prune: nothing is
    /// written or deleted where the link points.
    #[test]
    fn a_linked_backups_folder_is_left_alone() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-linked-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let elsewhere = dir.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::create_dir_all(dir.join("Project")).unwrap();
        for n in 1..=12 {
            std::fs::write(elsewhere.join(format!("Song backup {n}.scraft")), b"theirs").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&elsewhere, dir.join("Project/Backups")).unwrap();
        #[cfg(windows)]
        if let Err(err) = std::os::windows::fs::symlink_dir(&elsewhere, dir.join("Project/Backups")) {
            // Without Developer Mode or the right to create links (ERROR_PRIVILEGE_NOT_HELD),
            // Windows refuses the link, so there is no linked folder to test.
            assert_eq!(err.raw_os_error(), Some(1314), "could not create the link: {err}");
            eprintln!("skipped: this account may not create links ({err})");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let path = dir.join("Project/Song.scraft");
        std::fs::write(&path, b"session").unwrap();
        back_up(&path);
        let names = |d: &std::path::Path| std::fs::read_dir(d).unwrap().flatten().map(|f| f.file_name()).collect::<std::collections::BTreeSet<_>>();
        assert_eq!(names(&elsewhere).len(), 12, "nothing was added or pruned through the link");
        assert!(std::fs::read_dir(&elsewhere).unwrap().flatten().all(|f| std::fs::read(f.path()).unwrap() == b"theirs"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A name outside the range (`u32::MAX`) is left alone, and the copy never overwrites an
    /// entry already at the name it writes.
    #[test]
    fn backup_never_overwrites_an_existing_entry() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-full-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Backups")).unwrap();
        let path = dir.join("Song.scraft");
        std::fs::write(&path, b"session").unwrap();
        let last = dir.join(format!("Backups/Song backup {}.scraft", u32::MAX));
        std::fs::write(&last, b"sentinel").unwrap();
        back_up(&path);
        assert_eq!(std::fs::read(&last).unwrap(), b"sentinel");
        let dest = dir.join("Backups/Song backup 1.scraft");
        std::fs::write(&dest, b"taken").unwrap();
        assert!(copy_new(&path, &dest).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"taken");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn backup_never_writes_through_a_link_to_an_outside_file() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Project/Backups")).unwrap();
        let outside = dir.join("outside.txt");
        std::fs::write(&outside, b"sentinel").unwrap();
        let path = dir.join("Project/Song.scraft");
        std::fs::write(&path, b"session").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join(format!("Project/Backups/Song backup {}.scraft", u32::MAX))).unwrap();
        back_up(&path);
        // #917: the planted `u32::MAX` name no longer takes part in numbering, so the backup
        // lands on the run the app actually writes and the link is left alone.
        let made = dir.join("Project/Backups/Song backup 1.scraft");
        assert_eq!(std::fs::read(&made).unwrap(), b"session", "the real backup was written");
        assert_eq!(std::fs::read(&outside).unwrap(), b"sentinel", "the link target is untouched");
        // A link at the number this save would use is still refused rather than followed.
        let taken = dir.join("Project/Backups/Song backup 2.scraft");
        std::os::unix::fs::symlink(&outside, &taken).unwrap();
        back_up(&path);
        assert!(copy_new(&path, &taken).is_err());
        assert_eq!(std::fs::read(&outside).unwrap(), b"sentinel");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #917: a planted `Song backup 4294967295.scraft` in a shared folder used to turn backups
    /// off silently and permanently — `max().checked_add(1)` overflowed, so every save logged
    /// "numbers are exhausted" and wrote nothing. Numbering now walks the run from 1.
    #[test]
    fn a_planted_high_backup_number_does_not_turn_backups_off() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-planted-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Backups")).unwrap();
        let path = dir.join("Song.scraft");
        std::fs::write(&path, b"session").unwrap();
        std::fs::write(dir.join(format!("Backups/Song backup {}.scraft", u32::MAX)), b"planted").unwrap();
        back_up(&path);
        assert_eq!(std::fs::read(dir.join("Backups/Song backup 1.scraft")).unwrap(), b"session");
        assert_eq!(std::fs::read(dir.join(format!("Backups/Song backup {}.scraft", u32::MAX))).unwrap(), b"planted");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #917: a planted name inside the range still occupies its number, so a save never
    /// overwrites it. It counts as one backup, written when it was planted, and pruning still
    /// keeps the most recent versions around it rather than the highest numbers.
    #[test]
    fn a_planted_number_inside_the_run_does_not_prune_the_real_backups() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Backups")).unwrap();
        let path = dir.join("Song.scraft");
        for n in 1..=4 {
            std::fs::write(&path, format!("version {n}").as_bytes()).unwrap();
            back_up(&path);
        }
        std::fs::write(dir.join("Backups/Song backup 900.scraft"), b"planted").unwrap();
        // Enough saves that pruning runs: 4 + the planted one + 8 makes 13, of which 10 stay.
        for n in 5..=12 {
            std::fs::write(&path, format!("version {n}").as_bytes()).unwrap();
            back_up(&path);
        }
        let found = backup_contents(&dir);
        assert_eq!(found.len(), 10);
        for n in 4..=12 {
            assert!(found.contains(&format!("version {n}").into_bytes()), "version {n} was kept");
        }
        assert_eq!(std::fs::read(dir.join("Backups/Song backup 900.scraft")).unwrap(), b"planted");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_gives_sources_that_share_a_path_their_own_files() {
        let mut s = Session::default();
        let loud = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 64]] };
        let quiet = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 64]] };
        add_source(&mut s, "tone", loud, Some("Audio Files/tone.wav"), FileFormat::Wav);
        add_source(&mut s, "tone", quiet, Some("Audio Files/tone.wav"), FileFormat::Wav);
        let mut e = Engine::new(s);
        let dir = std::env::temp_dir().join(format!("soundcraft-shared-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Shared.scraft");
        save_session(&mut e, &path.to_string_lossy()).unwrap();
        let paths: Vec<_> = e.session().sources.iter().map(|src| src.path.clone()).collect();
        assert_eq!(paths.len(), 2);
        assert_ne!(paths[0], paths[1], "{paths:?}");
        let a = std::fs::read(dir.join(&paths[0])).unwrap();
        let b = std::fs::read(dir.join(&paths[1])).unwrap();
        assert_ne!(a, b);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod open_tests {
    use super::super::{AudioBuffer, ChannelFormat, Clip, EncodeOptions, Engine, FileFormat, SourceId, TrackKind, relink_videos};
    use super::*;
    use serde_json::json;

    #[test]
    fn a_file_named_by_many_sources_is_decoded_once() {
        let dir = std::env::temp_dir().join(format!("soundcraft-shared-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 480]] };
        std::fs::write(dir.join("k.wav"), craft_audio::encode(&audio, &EncodeOptions::default()).unwrap()).unwrap();
        let mut s = Session::default();
        for _ in 0..3 {
            add_source(&mut s, "k", audio.clone(), Some("k.wav"), FileFormat::Wav);
        }
        let path = dir.join("Song.scraft").to_string_lossy().into_owned();
        std::fs::write(&path, s.to_json().unwrap()).unwrap();
        let mut e = Engine::default();
        assert!(open_session(&mut e, &path).unwrap().is_empty());
        let (sources, pool) = (&e.session().sources, &e.session().pool);
        let first = pool.get(sources[0].id).unwrap();
        assert!(sources.iter().all(|src| pool.get(src.id).is_some_and(|a| Arc::ptr_eq(a, first))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `count` mono WAVs of `len` samples and then `last`, beside a session file that names them.
    fn past_the_limit(
        tag: &str,
        count: usize,
        len: usize,
        last: Option<(&str, craft_audio::EncodeFormat)>,
    ) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("soundcraft-past-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; len]] };
        let mut s = Session::default();
        let mut add = |name: &str, format| {
            std::fs::write(dir.join(name), craft_audio::encode(&audio, &EncodeOptions::new(format)).unwrap()).unwrap();
            add_source(&mut s, name, audio.clone(), Some(name), FileFormat::Wav);
        };
        (0..count).for_each(|i| add(&format!("{i}.wav"), craft_audio::EncodeFormat::Wav));
        if let Some((name, format)) = last {
            add(name, format);
        }
        let path = dir.join("Song.scraft");
        std::fs::write(&path, s.to_json().unwrap()).unwrap();
        (dir, path)
    }

    #[test]
    fn past_the_limit_an_impulse_response_still_loads() {
        let (dir, path) = past_the_limit("ir", 3, 48_000, Some(("room.wav", craft_audio::EncodeFormat::Wav)));
        let _room = crate::io::SessionAudioLimit::set(100_000);
        let mut e = Engine::default();
        assert_eq!(open_session(&mut e, &path).unwrap(), Vec::<String>::new());
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.execute("mix.insert", &serde_json::json!({"track": t, "plugin": "ir_reverb", "slot": 0})).unwrap();
        let r = e.execute("mix.impulse_load", &serde_json::json!({"track": t, "slot": 0, "path": dir.join("room.wav")}));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(r.is_ok(), "{r:?}");
    }

    #[test]
    fn past_the_limit_a_file_that_cannot_stream_opens() {
        let (dir, path) = past_the_limit("flac", 3, 48_000, Some(("last.flac", craft_audio::EncodeFormat::Flac)));
        let _room = crate::io::SessionAudioLimit::set(100_000);
        let missing = open_session(&mut Engine::default(), &path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(missing, Vec::<String>::new());
    }

    /// #882. Three sources of one file count once; the file that no longer fits in memory plays from
    /// disk instead of going missing, still does after Save As, and one that can't is named.
    #[test]
    fn a_session_past_what_fits_in_memory_plays_the_rest_from_disk() {
        let dir = std::env::temp_dir().join(format!("soundcraft-open-budget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 480]] };
        let write = |name: &str, format| std::fs::write(dir.join(name), craft_audio::encode(&audio, &EncodeOptions::new(format)).unwrap()).unwrap();
        write("a.wav", craft_audio::EncodeFormat::Wav);
        write("b.wav", craft_audio::EncodeFormat::Wav);
        write("c.flac", craft_audio::EncodeFormat::Flac);
        let mut s = Session::default();
        for name in ["a.wav", "a.wav", "a.wav", "b.wav", "c.flac"] {
            add_source(&mut s, name, audio.clone(), Some(name), FileFormat::Wav);
        }
        let path = dir.join("Song.scraft");
        std::fs::write(&path, s.to_json().unwrap()).unwrap();

        let opened = |room| {
            let _room = crate::io::SessionAudioLimit::set(room);
            let mut e = Engine::default();
            let missing = open_session(&mut e, &path).unwrap();
            (e, missing)
        };
        let from_disk = |e: &Engine| -> Vec<Option<bool>> {
            let s = e.session();
            s.sources.iter().map(|x| s.pool.get(x.id).map(|a| soundcraft_mix::streamed(a).is_some())).collect()
        };
        let (e, missing) = opened(3 * 480);
        assert_eq!((from_disk(&e), missing.len()), (vec![Some(false); 5], 0));
        let (mut e, missing) = opened(700);
        assert_eq!(from_disk(&e), [Some(false), Some(false), Some(false), Some(true), None]);
        assert!(missing.len() == 1 && missing[0].contains("c.flac") && missing[0].contains("too large"), "{missing:?}");
        save_session(&mut e, &dir.join("Other/Song.scraft").to_string_lossy()).unwrap();
        assert_eq!(from_disk(&e)[3], Some(true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file that can't play from disk gets its memory before the ones that can, wherever the session names it.
    #[test]
    fn a_file_that_cannot_stream_opens_before_those_that_can() {
        let dir = tempfile::tempdir().unwrap();
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 480]] };
        let mut s = Session::default();
        for (name, format) in [("a.wav", FileFormat::Wav), ("b.wav", FileFormat::Wav), ("c.flac", FileFormat::Flac)] {
            let encode = if format == FileFormat::Flac { craft_audio::EncodeFormat::Flac } else { craft_audio::EncodeFormat::Wav };
            std::fs::write(dir.path().join(name), craft_audio::encode(&audio, &EncodeOptions::new(encode)).unwrap()).unwrap();
            add_source(&mut s, name, audio.clone(), Some(name), format);
        }
        let path = dir.path().join("Song.scraft");
        std::fs::write(&path, s.to_json().unwrap()).unwrap();
        let _room = crate::io::SessionAudioLimit::set(700);
        let mut e = Engine::default();
        assert_eq!(open_session(&mut e, &path).unwrap(), Vec::<String>::new());
        let s = e.session();
        let from_disk: Vec<_> = s.sources.iter().map(|x| soundcraft_mix::streamed(s.pool.get(x.id).unwrap()).is_some()).collect();
        assert_eq!(from_disk, [true, true, false]);
    }

    /// Import Session Data reads in that order too.
    #[test]
    fn an_imported_file_that_cannot_stream_is_read_before_those_that_can() {
        let dir = tempfile::tempdir().unwrap();
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 480]] };
        let mut s = Session::default();
        let t = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        for (name, format) in [("a.wav", FileFormat::Wav), ("b.wav", FileFormat::Wav), ("c.flac", FileFormat::Flac)] {
            let encode = if format == FileFormat::Flac { craft_audio::EncodeFormat::Flac } else { craft_audio::EncodeFormat::Wav };
            std::fs::write(dir.path().join(name), craft_audio::encode(&audio, &EncodeOptions::new(encode)).unwrap()).unwrap();
            let source = add_source(&mut s, name, audio.clone(), Some(name), format);
            let clip = soundcraft_model::Clip::audio(s.new_clip_id(), name, source, 480 * source.0 as i64, 0, 480);
            s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(clip);
        }
        let path = dir.path().join("Song.scraft");
        std::fs::write(&path, s.to_json().unwrap()).unwrap();
        let _room = crate::io::SessionAudioLimit::set(700);
        let mut e = Engine::default();
        e.execute("file.import_session_data", &serde_json::json!({"path": path})).unwrap();
        let s = e.session();
        for x in &s.sources {
            let audio = s.pool.get(x.id).unwrap_or_else(|| panic!("{} is missing", x.path));
            assert_eq!(soundcraft_mix::streamed(audio).is_some(), x.format != FileFormat::Flac, "{}", x.path);
        }
        assert_eq!(s.sources.len(), 3);
    }

    /// #882: many small files in a browser session are held to one limit too, and what a bundle may
    /// hold always opens again.
    #[test]
    fn a_bundle_is_held_to_what_fits_in_memory() {
        let mut s = Session::default();
        for name in ["a", "b"] {
            add_source(&mut s, name, AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 480]] }, None, FileFormat::Wav);
        }
        let (bytes, _) = crate::io::session_bundle(&s).unwrap();
        let missing = |room| {
            let _room = crate::io::SessionAudioLimit::set(room);
            crate::io::open_session_bytes(&mut Engine::default(), "Song.scraftz", &bytes).unwrap()
        };
        assert_eq!(missing(960), Vec::<String>::new());
        assert_eq!(missing(959).len(), 1);
    }

    #[test]
    fn sources_playing_one_file_share_it_when_saved() {
        let dir = std::env::temp_dir().join(format!("soundcraft-shared-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Audio Files")).unwrap();
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 480]] };
        std::fs::write(dir.join("Audio Files/k.wav"), craft_audio::encode(&audio, &EncodeOptions::default()).unwrap()).unwrap();
        let mut s = Session::default();
        for _ in 0..3 {
            add_source(&mut s, "k", audio.clone(), Some("Audio Files/k.wav"), FileFormat::Wav);
        }
        s.sources.iter_mut().for_each(|src| src.unsaved = false);
        let path = dir.join("Song.scraft").to_string_lossy().into_owned();
        std::fs::write(&path, s.to_json().unwrap()).unwrap();
        let mut e = Engine::default();
        open_session(&mut e, &path).unwrap();
        assert_eq!(save_session(&mut e, &path).unwrap(), 0);
        assert!(e.session().sources.iter().all(|src| src.path == "Audio Files/k.wav"));
        assert_eq!(save_copy(&e, &dir.join("copy/Song.scraft").to_string_lossy()).unwrap(), 1);
        assert_eq!(std::fs::read_dir(dir.join("copy/Audio Files")).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn stored_paths_are_taken_from_the_session_folder() {
        let session = std::env::temp_dir().join("s").join("Song.scraft");
        assert_eq!(stored_path("Audio Files/k.wav", &session), Ok(session.with_file_name("Audio Files").join("k.wav")));
        #[cfg(windows)]
        assert_eq!(stored_path("Audio Files/take:2.wav", &session), Err("not opened: the path is not valid".into()));
        #[cfg(not(windows))]
        assert_eq!(stored_path(r"C:\Audio\k.wav", &session), Err("not opened: the path is not valid".into()));
    }

    #[test]
    fn stored_media_paths_are_followed_only_on_this_computer() {
        let dir = std::env::temp_dir().join(format!("soundcraft-stored-paths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 480]] };
        std::fs::write(dir.join("k.wav"), craft_audio::encode(&audio, &EncodeOptions::default()).unwrap()).unwrap();
        let mut saved = Session::default();
        let t = saved.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let src = add_source(&mut saved, "k", audio, Some("../k.wav"), FileFormat::Wav);
        let id = saved.new_clip_id();
        crate::edit::place_clip(&mut saved, t, Clip::audio(id, "k", src, 0, 0, 480));
        // In a folder of its own, so a movie named `k.wav` is not relinked to a file beside it.
        std::fs::create_dir_all(dir.join("s")).unwrap();
        let path = dir.join("s").join("Song.scraft").to_string_lossy().into_owned();
        let mut stored = vec![r"\\192.0.2.1\share\x.wav".to_string(), "file://192.0.2.1/s/x.wav".to_string()];
        // Linux reads `//tmp/…` as the local `/tmp/…`, so only the path check keeps it from being read.
        if cfg!(unix) {
            stored.push(format!("/{}", dir.join("k.wav").display()));
        }
        let refused = |m: &str| m.contains("not opened: the path is on another computer");
        for p in stored {
            let mut s = saved.clone();
            s.sources[0].path.clone_from(&p);
            let id = SourceId(s.alloc());
            s.videos.push(soundcraft_model::VideoSource {
                id,
                name: "x".into(),
                path: p.clone(),
                width: 0,
                height: 0,
                frame_rate: 0.0,
                duration: 0.0,
                codec: String::new(),
                offline: None,
            });
            std::fs::write(&path, s.to_json().unwrap()).unwrap();
            let mut r = Engine::default();
            let missing = open_session(&mut r, &path).unwrap();
            assert_eq!(missing.iter().filter(|m| refused(m)).count(), 2, "{p}: {missing:?}");
            assert!(r.session().pool.get(r.session().sources[0].id).is_none(), "{p}");
            assert!(r.session().videos[0].offline.is_some(), "{p}");
            let mut into = Engine::default();
            let imported = into.execute("file.import_session_data", &json!({"path": path})).unwrap();
            assert!(imported["missing"].as_array().unwrap().iter().any(|m| m.as_str().is_some_and(refused)), "{p}: {imported}");
            assert!(into.session().pool.get(into.session().sources[0].id).is_none(), "{p}");
        }
        // A path relative to the session opens.
        std::fs::write(&path, saved.to_json().unwrap()).unwrap();
        let mut r = Engine::default();
        assert!(open_session(&mut r, &path).unwrap().is_empty());
        assert!(r.session().pool.get(r.session().sources[0].id).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every outcome of [`relink_videos`] for a movie: its file is there; it is gone but a file of
    /// the same name is next to the session or in its `Video Files` (relinked); it is gone with
    /// no copy (offline, path kept); its stored path is refused, with or without such a copy.
    #[test]
    fn each_movie_is_kept_relinked_or_offline() {
        let dir = std::env::temp_dir().join(format!("soundcraft-relink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Movies")).unwrap();
        std::fs::create_dir_all(dir.join("Video Files")).unwrap();
        for f in ["Movies/here.mov", "near.mov", "Video Files/filed.mov", "remote_copy.mov"] {
            std::fs::write(dir.join(f), b"movie").unwrap();
        }
        let session = dir.join("Song.scraft");
        let mut s = Session::default();
        let stored = [
            "Movies/here.mov",
            "Old/near.mov",
            "Old/filed.mov",
            "Old/gone.mov",
            "file://192.0.2.1/s/remote.mov",
            "file://192.0.2.1/s/remote_copy.mov",
        ];
        for path in stored {
            let id = SourceId(s.alloc());
            s.videos.push(soundcraft_model::VideoSource {
                id,
                name: path.into(),
                path: path.into(),
                width: 0,
                height: 0,
                frame_rate: 0.0,
                duration: 0.0,
                codec: String::new(),
                offline: None,
            });
        }
        let missing = relink_videos(&mut s, &session);
        let got: Vec<(String, Option<String>)> = s.videos.iter().map(|v| (v.path.clone(), v.offline.clone())).collect();
        let at = |f: &str| dir.join(f).to_string_lossy().into_owned();
        assert_eq!(got[0], (stored_path("Movies/here.mov", &session).unwrap().to_string_lossy().into_owned(), None));
        assert_eq!(got[1], (at("near.mov"), None));
        // Joined part by part, as `relink_videos` does: `join("Video Files/filed.mov")` keeps the `/`,
        // which differs from the relinked path on Windows.
        assert_eq!(got[2], (dir.join("Video Files").join("filed.mov").to_string_lossy().into_owned(), None));
        assert_eq!(got[3], ("Old/gone.mov".into(), Some("file not found".into())));
        assert_eq!(got[4].0, stored[4]);
        assert!(got[4].1.as_deref().is_some_and(|why| why.starts_with("not opened:")), "{:?}", got[4]);
        assert_eq!(got[5], (at("remote_copy.mov"), None));
        assert_eq!(missing.len(), 2, "{missing:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_movie_is_offline_and_keeps_its_stored_path() {
        // The stored path is relative to the session and names no file. The movie is offline, so
        // the Video track never opens the stored string (the working directory would resolve
        // it), and the string is kept: saved into another folder, the session finds the movie
        // once it is back there under the same relative path.
        let dir = std::env::temp_dir().join(format!("soundcraft-missing-movie-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (first, moved) = (dir.join("a"), dir.join("b"));
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(moved.join("Movies")).unwrap();
        let mut s = Session::default();
        let id = SourceId(s.alloc());
        s.videos.push(soundcraft_model::VideoSource {
            id,
            name: "gone".into(),
            path: "Movies/gone.mov".into(),
            width: 0,
            height: 0,
            frame_rate: 0.0,
            duration: 0.0,
            codec: String::new(),
            offline: None,
        });
        let session = first.join("Song.scraft");
        std::fs::write(&session, s.to_json().unwrap()).unwrap();
        let mut e = Engine::default();
        let missing = open_session(&mut e, &session).unwrap();
        assert_eq!(missing, vec![format!("{} (video)", stored_path("Movies/gone.mov", &session).unwrap().display())]);
        let v = &e.session().videos[0];
        assert_eq!((v.path.as_str(), v.offline.as_deref()), ("Movies/gone.mov", Some("file not found")));
        // Saved next to the movie's new home, the session opens it.
        let session = moved.join("Song.scraft");
        save_session(&mut e, session.to_str().unwrap()).unwrap();
        std::fs::write(moved.join("Movies").join("gone.mov"), b"movie").unwrap();
        let mut r = Engine::default();
        assert!(open_session(&mut r, &session).unwrap().is_empty());
        let v = &r.session().videos[0];
        assert_eq!(v.path, stored_path("Movies/gone.mov", &session).unwrap().to_string_lossy());
        assert!(v.offline.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(all(test, unix))]
mod pipe_tests {
    use super::super::{AudioBuffer, FileFormat};
    use super::*;
    use serde_json::json;

    #[test]
    fn a_pipe_named_as_media_is_refused_not_waited_on() {
        let dir = std::env::temp_dir().join(format!("soundcraft-pipe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("pipe.wav");
        assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
        let mut s = Session::default();
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 10]] };
        add_source(&mut s, "pipe", audio, Some(&fifo.to_string_lossy()), FileFormat::Wav);
        let path = dir.join("Song.scraft").to_string_lossy().into_owned();
        std::fs::write(&path, s.to_json().unwrap()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let pipe = fifo.to_string_lossy().into_owned();
        std::thread::spawn(move || {
            let mut e = Engine::default();
            let imported = e.execute("file.import_audio", &json!({"path": pipe})).is_ok();
            let _ = tx.send((imported, open_session(&mut e, &path).map_err(|err| err.to_string())));
        });
        let (imported, opened) = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert!(!imported);
        assert_eq!(opened.unwrap(), [fifo.display().to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
#[test]
fn save_session_copy_writes_the_exact_checked_extensionless_path() {
    // The extensionless file is chosen while it exists. If it disappears before writing, the
    // normal path resolver would otherwise redirect this copy over the open .scraft file.
    let dir = std::env::temp_dir().join(format!("soundcraft-copy-resolved-path-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let open = dir.join("Song.scraft");
    let extensionless = dir.join("Song");
    let mut e = Engine::default();
    save_session(&mut e, open.to_str().unwrap()).unwrap();
    let before = std::fs::read(&open).unwrap();
    std::fs::write(&extensionless, b"old copy").unwrap();
    let resolved = super::session_file(extensionless.to_str().unwrap());
    assert_eq!(resolved, extensionless);
    std::fs::remove_file(&extensionless).unwrap();
    assert_eq!(super::session_file(extensionless.to_str().unwrap()), open);
    save_session_copy_to(&mut e, resolved).unwrap();
    assert!(extensionless.is_file());
    assert_eq!(std::fs::read(&open).unwrap(), before);
    std::fs::remove_dir_all(&dir).unwrap();
}
