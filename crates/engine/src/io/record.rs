#[cfg(test)]
use super::import::add_source;
use super::import::{Link, MAX_IMPORT_SAMPLES, add_source_audio};
#[cfg(test)]
use super::session::{save_copy, save_session};
use super::{
    Arc, AudioBuffer, Clip, Engine, EngineError, FileFormat, OsStr, Path, PathBuf, Range, Samples, Session, SourceAudio, TrackId, probe_file,
    read_file,
};

/// A recording's plan, made when it starts: each record-enabled track's take file, where the
/// capture starts on the timeline, the loop length they split into when loop recording, and the
/// selected range. The range trims a punch or locates the first loop pass after pre-roll.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Recording {
    pub start: Samples,
    pub pass: Option<Samples>,
    /// Selected punch or loop range, stored as `punch` in autosave plans.
    pub punch: Option<Range>,
    /// Session samples the take's first sample precedes `start` by: the time between the first
    /// captured sample and the moment the sample at `start` was heard, less the record offset (a
    /// positive record offset places the take later). Negative when capture began after that
    /// moment. Older plans have none.
    #[serde(default)]
    pub placement_offset: Samples,
    /// The record offset `placement_offset` includes (it is the measured offset less this). A
    /// take that keeps nothing keeps its files when it would have kept something without it: an
    /// offset set wrong must not cost the recording. Older plans have none.
    #[serde(default)]
    pub record_offset: Samples,
    /// The input's sample rate, which the take files are written at.
    pub rate: u32,
    pub takes: Vec<Take>,
}

/// One track's take file.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Take {
    pub track: TrackId,
    pub path: PathBuf,
    pub channels: usize,
}

/// The `part`-th file (2, 3, …) of a take whose first file is `first`: a take recorded into
/// `Vox_01.wav` goes on in `Vox_01-2.wav`, `Vox_01-3.wav` and so on once a file holds
/// [`take_file_samples`]. The name is the first file's stem with `-part` and `.wav`, in its
/// folder (a first file without a stem gives `-2.wav`); `part` is taken as given, the recorder
/// asks for 2 and up.
///
/// A take recorded into a Media Folder ([`take_into`]) goes on as more recordings there.
pub fn take_part(first: &Path, part: usize) -> PathBuf {
    #[cfg(any(unix, windows))]
    if let (Some(wave), Some(folder)) = (capture(first), first.parent()) {
        return wave.part(part).capture_path(folder);
    }
    let mut name = first.file_stem().unwrap_or_default().to_os_string();
    name.push(format!("-{part}.wav"));
    first.with_file_name(name)
}

/// The Media Folder takes are recorded into now; `None`: the session's own folder. An error when
/// that Media Folder can't be written to.
pub fn record_folder(e: &Engine) -> Result<Option<PathBuf>, EngineError> {
    #[cfg(any(unix, windows))]
    if let Some(folder) = e.media_catalog.record_to.as_deref().filter(|_| e.media_catalog.enabled) {
        e.media_catalog.check_destination(folder)?;
        return Ok(Some(folder.to_owned()));
    }
    let _ = e;
    Ok(None)
}

/// `take`, the first file of a take in the session's folder, recorded into Media Folder `folder`
/// instead: a file searches don't see until the take is placed, which gives it its name there.
pub fn take_into(folder: &Path, take: &Path) -> PathBuf {
    #[cfg(any(unix, windows))]
    {
        let stem = take.file_stem().and_then(OsStr::to_str).unwrap_or("Take");
        craft_media_catalog::ManagedWave::new(stem).capture_path(folder)
    }
    #[cfg(not(any(unix, windows)))]
    folder.join(take)
}

/// The header of the take file at `path` while it holds `frames`: 32-bit float, RIFF or RF64 by
/// size, and as long whatever the size. One in a Media Folder holds its recording's identity.
pub fn take_header(path: &Path, rate: u32, channels: u16, frames: u64) -> std::io::Result<Vec<u8>> {
    #[cfg(any(unix, windows))]
    if let Some(wave) = capture(path) {
        return wave.capture_header(rate, channels, frames);
    }
    let _ = path;
    craft_audio::wav_float_header(rate, channels, frames).map_err(std::io::Error::other)
}

/// The recording being made at `path`, when it is one in a Media Folder ([`take_into`]).
#[cfg(any(unix, windows))]
fn capture(path: &Path) -> Option<craft_media_catalog::ManagedWave> {
    craft_media_catalog::ManagedWave::from_capture(path)
}

/// Every name the take recorded at `path` can have: `path` itself and, for one in a Media Folder,
/// the name it is published under, whether or not either can be seen now.
pub(crate) fn take_names(path: &Path) -> Vec<PathBuf> {
    let mut names = vec![path.to_owned()];
    #[cfg(any(unix, windows))]
    if let (Some(wave), Some(folder)) = (capture(path), path.parent()) {
        names.push(wave.path(folder));
    }
    names
}

/// Whether the take recorded at `path` (at `file` now) was deleted from its Media Folder: it is
/// missing under every name while the folder is connected and holds other files, so no later
/// look will find it. An empty folder may be the mount point of a drive that is away, which a
/// later look can still find it on. A folder that came back after the first look holds the take
/// again, so the take must still be missing under both its names once the folder is seen.
pub(crate) fn deleted_from_connected_folder(path: &Path, file: &Path) -> bool {
    // The folder first, the names after: a drive that comes back between the two looks holds the
    // take again, which the names then show.
    file.parent().is_some_and(super::folder_holds_other_files)
        && take_names(path).iter().map(PathBuf::as_path).chain([file]).all(|f| matches!(f.try_exists(), Ok(false)))
}

/// Where the take recorded at `path` is now, and whether that is a Media Folder, where it has
/// another name once it was placed.
pub(crate) fn take_file(path: &Path) -> (PathBuf, bool) {
    #[cfg(any(unix, windows))]
    if let (Some(wave), Some(folder)) = (capture(path), path.parent()) {
        let placed = wave.path(folder);
        return (if super::file_found(&placed) && !super::file_found(path) { placed } else { path.to_owned() }, true);
    }
    (path.to_owned(), false)
}

/// Give a take recorded into a Media Folder its name there, for the session to play it from
/// there: the link to it and its name in the session. `None` for any other take. A name a session
/// couldn't link to is refused before the take gets it, so the capture keeps its own.
#[cfg(any(unix, windows))]
fn publish_take(path: &Path) -> Result<Option<Link>, EngineError> {
    let (Some(wave), Some(folder)) = (capture(path), path.parent()) else { return Ok(None) };
    Link::storable(&wave.path(folder))?;
    injected_publish_refusal()?;
    let published = wave.publish_capture(folder).map_err(|err| EngineError::Io(err.to_string()))?;
    Link::to_wave(&published).map(Some)
}

#[cfg(not(any(unix, windows)))]
fn publish_take(_: &Path) -> Result<Option<Link>, EngineError> {
    Ok(None)
}

/// The most samples (frames × channels) one take file recorded at `rate` holds in a session at
/// `session_rate`, so that each file can be placed and the saved session opened again: no more
/// than an import ([`MAX_IMPORT_SAMPLES`]), and, when the take is converted to the session's rate,
/// no more than a conversion keeps per channel. The recorder goes on in the take's next file
/// ([`take_part`]) before one holds more. A `session_rate` of 0 gives the import limit.
pub fn take_file_samples(rate: u32, session_rate: u32) -> u64 {
    let import = MAX_IMPORT_SAMPLES as u64;
    if rate == session_rate {
        return import;
    }
    let converted = import.min(soundcraft_dsp::offline::MAX_OFFLINE_SAMPLES as u64);
    converted.saturating_mul(u64::from(rate)).checked_div(u64::from(session_rate)).map_or(import, |n| n.min(import))
}

/// What [`place_recording`] and [`finish_recording`] placed: the clips, and what went wrong reading
/// or decoding a take file, or bringing its header up to date at Stop (each also goes to the
/// engine's messages). A take whose file couldn't be read ends at that file.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PlacedRecording {
    pub clips: Vec<soundcraft_model::ClipId>,
    pub load_errors: Vec<String>,
    /// The first file of each take that held audio and would have kept some without the record
    /// offset, but kept none with it: the offset moved it before the record start, outside the
    /// punch range, or past the loop passes. Nothing was placed from it, and its files stay on
    /// disk: the offset may have been set wrong, and Undo can't bring back a deleted take.
    pub kept_for_offset: Vec<PathBuf>,
}

/// Place recorded take files as `plan` says, as one undo step ("Record"). A recording that places
/// no clip (a loop take stopped before the middle of its first pass, or one whose file could not
/// be read) adds no step.
pub fn place_recording(e: &mut Engine, plan: &Recording, takes: Vec<(TrackId, PathBuf)>) -> PlacedRecording {
    add_recording_in(e, plan.start, (plan.placement_offset, plan.record_offset), takes, plan.pass, plan.punch, &[]).recording()
}

/// A take file that couldn't be read as its take was placed, which ended that take there, or whose
/// header Stop couldn't bring up to date.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Unread {
    pub track: TrackId,
    /// The take was recorded into a Media Folder.
    pub managed: bool,
    /// The file, where it was then: one of its [`take_names`].
    pub path: PathBuf,
    /// What went wrong, naming the file.
    pub error: String,
}

/// [`place_recording`], also returning the take files that couldn't be read. A file left out
/// because the pre-roll, a punch or a loop keeps none of it isn't one of them. The files of
/// `takes` in `placed` are already in the session: they only hold their place in their take, so
/// the files after them go where they were recorded.
pub(crate) fn place_recording_reporting(
    e: &mut Engine,
    plan: &Recording,
    takes: Vec<(TrackId, PathBuf)>,
    placed: &[PathBuf],
) -> (Vec<soundcraft_model::ClipId>, Vec<Unread>) {
    let placed = add_recording_in(e, plan.start, (plan.placement_offset, plan.record_offset), takes, plan.pass, plan.punch, placed);
    (placed.clips, placed.unread)
}

/// [`place_recording`] at the end of a pass, which then deletes the files of each take nothing was
/// placed from: a pass stopped in the pre-roll, before the punch range, leaves no file behind. A
/// take with a placed clip keeps all its files, even those that hold only pre-roll: until the
/// finished session is saved, recovering an interrupted session finds the take from its first
/// file on. A take that keeps nothing only because of the record offset keeps its files
/// ([`PlacedRecording::kept_for_offset`]). A take with a file that couldn't be read, or whose
/// header couldn't be brought up to date (both are reported), is kept, and so is a file a source
/// names, in the session, in a document Undo or Redo can bring back, or in the session as last saved.
pub fn finish_recording(e: &mut Engine, plan: &Recording, takes: Vec<(TrackId, PathBuf)>) -> PlacedRecording {
    finish_recording_keeping(e, plan, takes).0
}

/// [`finish_recording`], also returning the part of `plan` recovery still has to place: the takes
/// recorded into a Media Folder that ended at a file Stop couldn't read (its drive went away, say),
/// with the plan's start, loop and punch. `None` when there are none. A take nothing was placed
/// from because the pre-roll, a punch or a loop keeps none of it isn't one of them, nor is one
/// whose placed files recovery couldn't tell from the rest (one kept in memory, or a loop pass),
/// nor one whose file was deleted from its connected Media Folder
/// ([`deleted_from_connected_folder`]) while another file of the recording is still there.
pub fn finish_recording_keeping(e: &mut Engine, plan: &Recording, takes: Vec<(TrackId, PathBuf)>) -> (PlacedRecording, Option<Recording>) {
    let (placed, kept, unused) = place_before_cleanup(e, plan, takes);
    for err in delete_takes(e, &unused) {
        log::warn!("recording: couldn't remove the unused take: {err}");
    }
    (placed, kept)
}

/// As for [`finish_recording_keeping`], leaving unused files to the caller.
/// A shared recording folder must keep names occupied until the autosave
/// no longer identifies those files as a recording in progress.
pub fn place_before_cleanup(e: &mut Engine, plan: &Recording, takes: Vec<(TrackId, PathBuf)>) -> (PlacedRecording, Option<Recording>, Vec<PathBuf>) {
    let not_covered = cover_unfinished(plan, &takes);
    let mut placed = add_recording_in(e, plan.start, (plan.placement_offset, plan.record_offset), takes, plan.pass, plan.punch, &[]);
    for take in not_covered {
        // What a pass or the punch keeps of it isn't known: none of its files is unused for certain.
        placed.unused.retain(|(track, _)| *track != take.track);
        // (a file that couldn't be read either is reported already, by the name it had by then)
        let names = take_names(&take.path);
        if !placed.unread.iter().any(|u| names.contains(&u.path)) {
            e.message(take.error.clone());
            placed.unread.push(take);
        }
    }
    let unused = std::mem::take(&mut placed.unused);
    let retry = std::mem::take(&mut placed.retry);
    let placed = placed.recording();
    let kept: Vec<Take> = plan.takes.iter().filter(|t| retry.contains(&t.track)).cloned().collect();
    let kept = (!kept.is_empty()).then(|| Recording { takes: kept, ..plan.clone() });
    (placed, kept, unused.into_iter().map(|(_, path)| path).collect())
}

/// Deletes `files`, take files nothing was placed from, and leaves those a source names, in the session, in a document
/// Undo or Redo can bring back, or in the session as last saved. Returns those that couldn't be deleted, with the reason;
/// a file that is already gone isn't one of them.
pub fn delete_takes(e: &Engine, files: &[PathBuf]) -> Vec<String> {
    if files.is_empty() {
        return Vec::new();
    }
    // Each path a source names, resolved once, so a Stop with many takes, sources and undo steps
    // stays cheap. A relative path is taken both ways: a saved source's is relative to the session
    // folder, an import's since the last save to the working folder.
    let dir = e.path.as_deref().and_then(|p| Path::new(p).parent()).map(Path::to_path_buf);
    let named: std::collections::HashSet<&str> =
        std::iter::once(e.session()).chain(e.kept_docs()).flat_map(|s| s.sources.iter().map(|src| src.path.as_str())).collect();
    let mut used = std::collections::HashSet::new();
    for path in named {
        let path = Path::new(path);
        used.insert(super::resolved(path));
        if let Some(d) = dir.as_deref().filter(|_| path.is_relative()) {
            used.insert(super::resolved(&d.join(path)));
        }
    }
    // A file that is already gone (the recorder removed it) is not a failure; one that can't be looked at (its folder
    // can't be searched, say) is, so it is named.
    files
        .iter()
        .filter(|path| !used.contains(&super::resolved(path)))
        .filter_map(|path| super::remove_file(path).err().filter(|_| !super::is_gone(path)))
        .map(|err| err.to_string())
        .collect()
}

/// Makes the header of each take file that holds more audio than its header says cover all of it, as
/// recovery does: the take writer hit a bug before it wrote the last one. Placed by the old length,
/// the take would lose its end, and a file no pass or punch keeps any of would be removed with
/// that audio in it. Returns the files this couldn't be done for, or couldn't be told for.
fn cover_unfinished(plan: &Recording, takes: &[(TrackId, PathBuf)]) -> Vec<Unread> {
    let mut not_covered = Vec::new();
    for (track, path) in takes {
        let Some(take) = plan.takes.iter().find(|t| t.track == *track) else { continue };
        let (file, managed) = take_file(path);
        let covered = probe_file(&file)
            .map_err(|err| err.to_string())
            .and_then(|info| crate::autosave::cover_take(path, &file, info.frames, take.channels, plan.rate).map_err(|err| err.to_string()));
        if let Err(err) = covered {
            let error = format!("{}: the end of this take may be missing from the session, so its file is kept: {err}", file.display());
            not_covered.push(Unread { track: *track, managed, path: file, error });
        }
    }
    not_covered
}

/// Turn recorded take files into clips at `start`, as one undo step ("Record"); each file is the
/// source of its clips. `takes` are grouped by track; a track's files, in the order given (the
/// recorder's order: first file, then [`take_part`] 2, 3, …), are one take that went on in a new
/// file when one was full, and its clips are cut where one file ends and the next begins. A file
/// that can't be read ends its take there: where the files after it go depends on its length. With
/// `pass` (loop recording), a take becomes one clip per complete pass plus a final partial pass
/// past its midpoint (at most 1000), each pass after the first on a new playlist.
pub fn add_recording(e: &mut Engine, start: Samples, takes: Vec<(TrackId, PathBuf)>, pass: Option<Samples>) -> Vec<soundcraft_model::ClipId> {
    add_recording_in(e, start, (0, 0), takes, pass, None, &[]).clips
}

/// What [`add_recording_in`] placed and left.
struct Placed {
    clips: Vec<soundcraft_model::ClipId>,
    /// The files of the takes nothing was placed from because the pre-roll, a punch or a loop kept
    /// none of them, whose files could all be read, and that would have kept none without the
    /// record offset either.
    unused: Vec<(TrackId, PathBuf)>,
    /// The first file of each take kept on disk because only the record offset made it keep
    /// nothing (see [`PlacedRecording::kept_for_offset`]).
    kept_for_offset: Vec<PathBuf>,
    /// The files that couldn't be read, each of which ended its take.
    unread: Vec<Unread>,
    /// The tracks whose take, recorded into a Media Folder, ended at a file that couldn't be read,
    /// and that recovery can place the rest of from the plan: each file placed from it plays from
    /// the Media Folder, where recovery finds it in the session, and no loop pass was placed. Not
    /// one whose file was deleted from its connected Media Folder.
    retry: Vec<TrackId>,
}

impl Placed {
    /// What the callers outside recovery are told: the clips, every read failure, and the files
    /// kept because only the record offset left nothing of their take.
    fn recording(self) -> PlacedRecording {
        let load_errors = self.unread.into_iter().map(|u| u.error).collect();
        PlacedRecording { clips: self.clips, load_errors, kept_for_offset: self.kept_for_offset }
    }
}

/// [`add_recording`] with an optional selection: a punch cuts each clip to it, so the material
/// around the punch isn't overwritten; a loop's passes start at it, after any pre-roll. `shift` is
/// the placement offset and the record offset it includes ([`Recording::record_offset`]). Also tells
/// which takes nothing was placed from, and which files couldn't be read ([`Placed`]). The files in
/// `placed` are already in the session ([`place_recording_reporting`]).
fn add_recording_in(
    e: &mut Engine,
    start: Samples,
    (shift, record_offset): (Samples, Samples),
    takes: Vec<(TrackId, PathBuf)>,
    pass: Option<Samples>,
    punch: Option<Range>,
    placed: &[PathBuf],
) -> Placed {
    let before = e.session_arc();
    let hz = e.session().sample_rate.hz();
    // A take placed while the transport runs on (a punch-out) is decoded into memory: opening a
    // stream registers it under the lock the audio thread reads every stream through, and a
    // buffer it can't take that lock for plays silence. Once stopped, a long take streams.
    let stream = !e.transport.playing;
    let recorded: Vec<PathBuf> = takes.iter().map(|(_, path)| path.clone()).collect();
    let mut tracks: Vec<(TrackId, Vec<PathBuf>)> = Vec::new();
    for (tid, path) in takes {
        match tracks.iter_mut().find(|(t, _)| *t == tid) {
            Some((_, files)) => files.push(path),
            None => tracks.push((tid, vec![path])),
        }
    }
    // Without a loop, a punch or a positive shift every file is placed whole, so each is loaded
    // once, here. With one, each file's length is read from its header first; a file is loaded
    // once the take is laid out and it holds a kept span, one file at a time, so a punch on a take
    // of several files loads no more than the files it keeps. A file long enough to stream, at
    // the session's rate, plays from disk when `stream` allows ([`load_take`]); any other is
    // decoded into memory.
    let every_file_placed = pass.is_none() && punch.is_none() && shift <= 0;
    // What a drive that is away left at its path can hold files too: only another file of this
    // recording shows that the folder is the one a missing take was made in.
    let was_deleted = |path: &Path, file: &Path| {
        let beside = |p: &PathBuf| p != path && p.parent() == path.parent() && super::file_found(take_file(p).0);
        deleted_from_connected_folder(path, file) && recorded.iter().any(beside)
    };
    let mut out = Vec::new();
    let mut unused = Vec::new();
    let mut kept_for_offset = Vec::new();
    let mut unread = Vec::new();
    let mut retry = Vec::new();
    for (tid, paths) in tracks {
        let mut files = Vec::new();
        let count = paths.len();
        let allocation =
            paths.first().and_then(|first| e.take_destinations.get(tid, first)).cloned().unwrap_or_else(|| super::allocation(e.session(), tid));
        let managed = paths.iter().any(|p| take_file(p).1);
        // A relative folder of an unsaved session is temporary. Its first Save
        // must gather the recording before the temporary directory goes away.
        let temporary = paths.first().is_some_and(|first| e.take_destinations.temporary(tid, first));
        let allocated = !temporary && allocation.as_ref().is_some_and(|p| p.is_absolute() || e.path.is_some());
        let mut problems = Vec::new();
        // Every file read plays from its Media Folder.
        let mut linked = true;
        // The file that couldn't be read was deleted from its connected Media Folder: no recovery
        // will find it again.
        let mut deleted = false;
        for path in paths {
            // Where the take recorded at `path` is now: its file's published name once it has one.
            let (file, in_media) = take_file(&path);
            if placed.contains(&path) {
                // Already in the session: only its length is needed, for where the next file goes.
                match measure_take_file(&file, hz) {
                    Ok(file) => files.push(TakeFile { placed: true, ..file }),
                    Err(err) => {
                        deleted = in_media && was_deleted(&path, &file);
                        problems.push((file, err.to_string()));
                        break;
                    }
                }
                continue;
            }
            // Asked before the take is published, while its folder is as the recorder left it.
            let gone = in_media && was_deleted(&path, &file);
            // A take that can't be named in its Media Folder is kept like any unsaved audio, read
            // from where it is.
            let link = publish_take(&path)
                .and_then(|link| {
                    #[cfg(any(unix, windows))]
                    if !in_media && allocated {
                        return Link::allocated_take(&path).map(Some);
                    }
                    Ok(link)
                })
                .unwrap_or_else(|err| {
                    e.message(format!("{}: save the session to keep this recording, which couldn't be finished there ({err})", path.display()));
                    None
                });
            let in_place = link.is_some() || !in_media;
            let name = take_name(&path);
            // Without a link, the file as it is now: a capture recovery finds already published
            // is under its published name, not the capture's.
            let read_at = link.as_ref().map_or_else(|| take_file(&path).0, |l| PathBuf::from(&l.path));
            let read = if every_file_placed { read_take_file(&read_at, hz, stream && in_place) } else { measure_take_file(&read_at, hz) };
            // Where the files after an unreadable one go depends on its length: the take ends there.
            match read {
                Ok(file) => {
                    linked &= link.is_some();
                    files.push(TakeFile { name, link, unsaved: file.unsaved || !in_place, ..file });
                }
                Err(err) => {
                    problems.push((path, err.to_string()));
                    deleted = gone;
                    break;
                }
            }
        }
        let all_read = files.len() == count;
        // What the take would keep with the record offset taken out: a take that keeps nothing
        // but would have kept audio without it was moved out by the offset, not stopped in the
        // pre-roll or before the punch, and keeps its files.
        let held = files.iter().fold(0, |n: Samples, f| n.saturating_add(f.len));
        let first = files.first().map(|f| f.path.clone());
        // A pass stopped in the pre-roll arrives with its punch range cut to nothing at the
        // punch-in, so neither way keeps the audio a negative offset's tail took in after it.
        let unshifted = shift.saturating_add(record_offset);
        let kept_without_offset = record_offset != 0 && held > 0 && !kept_spans(start, unshifted, held, pass, punch).is_empty();
        let kept_without_offset = kept_without_offset && all_read && e.session().track(tid).is_some();
        // A temporary split take has no stable link for matching a prefix
        // after Save gathers it. Publish the track together or retry it as
        // a whole, without duplicating earlier parts or consuming an Undo.
        let (clips, skipped, placing) = if temporary && count > 1 {
            if all_read {
                let mut candidate = e.session().clone();
                let result = place_take(&mut candidate, tid, files, start, shift, pass, punch, stream);
                if result.2.is_empty() {
                    *e.session_mut() = candidate;
                    result
                } else {
                    (Vec::new(), Vec::new(), result.2)
                }
            } else {
                (Vec::new(), Vec::new(), Vec::new())
            }
        } else {
            place_take(e.session_mut(), tid, files, start, shift, pass, punch, stream)
        };
        let failed = !problems.is_empty() || !placing.is_empty();
        if failed && (temporary || ((managed || allocated) && linked && !deleted && (pass.is_none() || clips.is_empty()))) {
            retry.push(tid);
        }
        for (path, error) in problems.into_iter().chain(placing) {
            e.message(error.clone());
            unread.push(Unread { track: tid, managed, path, error });
        }
        // A take the offset alone threw away keeps its files: only a pre-roll, punch or loop
        // that keeps none of a take makes them unused.
        let thrown_away = kept_without_offset && clips.is_empty();
        if thrown_away {
            kept_for_offset.extend(first);
        }
        out.extend(clips);
        if all_read && !thrown_away {
            unused.extend(skipped.into_iter().map(|path| (tid, path)));
        }
    }
    soundcraft_mix::forget_recorded(&recorded);
    if !out.is_empty() {
        e.push_undo("Record", before);
        e.note_recorded(&out);
    }
    Placed { clips: out, unused, kept_for_offset, unread, retry }
}

/// One file of a take: its length at the session's rate (`hz`), whether it is recorded at
/// another rate, and its audio at the session's rate once loaded.
struct TakeFile {
    path: PathBuf,
    len: Samples,
    /// Its audio was resampled or the Media Folder refused publication: it is loaded rather than
    /// streamed, and its source keeps it in memory for Save. A take with a [`link`](Self::link)
    /// (published, resampled or not) plays from that file instead ([`Link::attach`]).
    unsaved: bool,
    audio: Option<Arc<SourceAudio>>,
    /// What its source is called.
    name: String,
    /// The file in a Media Folder its source plays.
    link: Option<Link>,
    /// It is in the session already: it only holds its place in the take.
    placed: bool,
}

/// What the source of the take recorded at `path` is called.
fn take_name(path: &Path) -> String {
    #[cfg(any(unix, windows))]
    if let Some(wave) = capture(path) {
        return wave.stem().to_owned();
    }
    path.file_stem().and_then(OsStr::to_str).unwrap_or("Take").to_owned()
}

/// A take file's audio at the session's rate `hz`, and whether it was recorded at another rate.
fn decode_take(path: &Path, hz: u32) -> Result<(AudioBuffer, bool), EngineError> {
    let bytes = read_file(path)?;
    let (_, mut buf) = craft_audio::decode(&bytes, None).map_err(|err| EngineError::Io(format!("{}: {err}", path.display())))?;
    let resampled = buf.sample_rate != hz && buf.sample_rate > 0;
    if resampled {
        buf.channels = soundcraft_dsp::offline::resample(&buf.channels, buf.sample_rate, hz);
        buf.sample_rate = hz;
    }
    Ok((buf, resampled))
}

/// A take file's audio at the session's rate `hz`, and whether it was recorded at another rate.
/// A file at the session's rate that holds enough to stream (a PCM WAV or AIFF, as a saved
/// session's long files are opened) plays from disk, so a long take is not held in memory once
/// it is placed; any other is decoded whole, converted to `hz` when it was recorded at another
/// rate. Without `stream` every file is decoded.
fn load_take(path: &Path, hz: u32, stream: bool) -> Result<(Arc<SourceAudio>, bool), EngineError> {
    injected_read_failure(path)?;
    // (a file that can't be streamed, or opened, is decoded: that reports what is wrong with it)
    if stream
        && crate::file_access::check_read(path).is_ok()
        && let Ok(Some(audio)) = super::session::stream_file(path, hz, None)
    {
        return Ok((audio, false));
    }
    let (buf, resampled) = decode_take(path, hz)?;
    Ok((Arc::new(SourceAudio::new(buf)), resampled))
}

#[cfg(test)]
thread_local! {
    /// While set, reading any take file to place it fails on this thread, as a drive that goes
    /// away after recovery repaired a take would make it.
    pub(crate) static FAIL_TAKE_READS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
thread_local! {
    /// While set, reading a take file to place it fails on this thread when its name contains this
    /// text, as a drive that goes away at that file, while its folder still lists the others.
    pub(crate) static FAIL_TAKE_READ_OF: std::cell::RefCell<Option<&'static str>> = const { std::cell::RefCell::new(None) };
}

/// The read failure a test injects into placing the take file at `path` ([`FAIL_TAKE_READS`],
/// [`FAIL_TAKE_READ_OF`]).
#[cfg(test)]
fn injected_read_failure(path: &Path) -> Result<(), EngineError> {
    let named = FAIL_TAKE_READ_OF.with_borrow(|name| name.is_some_and(|name| path.file_name().is_some_and(|f| f.to_string_lossy().contains(name))));
    if FAIL_TAKE_READS.get() || named {
        let err = std::io::Error::other("injected read failure");
        return Err(EngineError::Io(format!("{}: {err}", path.display())));
    }
    Ok(())
}

#[cfg(not(test))]
fn injected_read_failure(_: &Path) -> Result<(), EngineError> {
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// While set, giving a take its name in its Media Folder fails on this thread, as a folder
    /// that refuses it would make it.
    pub(crate) static REFUSE_PUBLICATION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The refusal a test injects into publishing a take ([`REFUSE_PUBLICATION`]).
#[cfg(all(test, any(unix, windows)))]
fn injected_publish_refusal() -> Result<(), EngineError> {
    if REFUSE_PUBLICATION.get() {
        return Err(EngineError::Io("injected refusal".into()));
    }
    Ok(())
}

#[cfg(all(not(test), any(unix, windows)))]
fn injected_publish_refusal() -> Result<(), EngineError> {
    Ok(())
}

/// A take file loaded ([`load_take`]), at the session's rate `hz`.
fn read_take_file(path: &Path, hz: u32, stream: bool) -> Result<TakeFile, EngineError> {
    let (audio, resampled) = load_take(path, hz, stream)?;
    let len = i64::try_from(soundcraft_mix::source_frames(&audio)).unwrap_or(0);
    Ok(TakeFile { path: path.to_path_buf(), len, unsaved: resampled, audio: Some(audio), name: take_name(path), link: None, placed: false })
}

/// A take file's length at the session's rate `hz`, from its header alone ([`probe_file`]).
fn measure_take_file(path: &Path, hz: u32) -> Result<TakeFile, EngineError> {
    injected_read_failure(path)?;
    let info = probe_file(path)?;
    let resampled = info.sample_rate != hz && info.sample_rate > 0;
    let frames = usize::try_from(info.frames).unwrap_or(usize::MAX);
    let len = if resampled { soundcraft_dsp::offline::resampled_len(frames, info.sample_rate, hz) } else { frames };
    let len = i64::try_from(len).unwrap_or(i64::MAX);
    Ok(TakeFile { path: path.to_path_buf(), len, unsaved: resampled, audio: None, name: take_name(path), link: None, placed: false })
}

/// Place one track's take, from its files in order, as [`add_recording_in`] says. A file that
/// holds a kept span and isn't loaded yet is loaded now; one that can't be ends the take there,
/// as an unreadable file does, and that file and what went wrong are returned beside the clips, after
/// the take's files when nothing at all was placed from it.
#[allow(clippy::too_many_arguments)]
fn place_take(
    s: &mut Session,
    tid: TrackId,
    files: Vec<TakeFile>,
    start: Samples,
    shift: Samples,
    pass: Option<Samples>,
    punch: Option<Range>,
    stream: bool,
) -> (Vec<soundcraft_model::ClipId>, Vec<PathBuf>, Vec<(PathBuf, String)>) {
    let mut problems = Vec::new();
    // A track deleted while it recorded gets nothing: none of its files is placed from.
    if s.track(tid).is_none() {
        return (Vec::new(), files.into_iter().map(|f| f.path).collect(), problems);
    }
    let hz = s.sample_rate.hz();
    // The span of the take each file holds.
    let mut len: i64 = 0;
    let files: Vec<_> = files
        .into_iter()
        .map(|f| {
            let from = len;
            len = len.saturating_add(f.len);
            (f, Range::new(from, len))
        })
        .collect();
    // Work out what each pass keeps first, so a file nothing is placed from isn't read or registered.
    // A loop take stopped before the middle of its first pass keeps nothing, and its files are not
    // registered.
    let kept_passes = kept_spans(start, shift, len, pass, punch);
    let mut sources = Vec::new();
    let mut unused = Vec::new();
    for (file, span) in files {
        if file.placed {
            continue;
        }
        if !kept_passes.iter().any(|(_, kept, _)| kept.intersect(&span).is_some()) {
            unused.push(file.path);
            continue;
        }
        let read = match file.audio {
            Some(audio) => Ok(audio),
            None => load_take(&file.path, hz, stream && !file.unsaved).map(|(audio, _)| audio),
        };
        let audio = match read {
            Ok(audio) => audio,
            Err(err) => {
                problems.push((file.path, err.to_string()));
                break;
            }
        };
        // (its clips stay within what it holds, should the header have said more)
        let frames = i64::try_from(soundcraft_mix::source_frames(&audio)).unwrap_or(0);
        let span = Range::new(span.start, span.start.saturating_add(frames.min(span.len())));
        let name = file.name;
        // (where the file's first sample belongs, moved like its clips: a clip cut from it counts on from there)
        let stamp = super::time_stamp(s, start.saturating_sub(shift).saturating_add(span.start), s.sample_rate);
        let src = add_source_audio(s, &name, audio, Some(&file.path.to_string_lossy()), FileFormat::Wav);
        if let Some(x) = s.sources.last_mut() {
            x.unsaved = file.unsaved;
            x.time_reference = stamp.time_reference;
            if let Some(link) = file.link {
                x.name.clone_from(&name);
                link.attach(x);
            }
        }
        sources.push((src, name, span));
    }
    let mut out = Vec::new();
    // The first pass that keeps anything goes on the playlist in use, each later one on a new
    // playlist: a pass capture had not reached yet, or one outside the punch, takes none.
    for (n, (_, kept, clip_start)) in kept_passes.into_iter().enumerate() {
        if n > 0
            && let Some(t) = s.track_mut(tid)
        {
            t.playlists.push(soundcraft_model::Playlist::new(crate::cmd::more_util::new_playlist_name(t)));
            let last = t.playlists.len() - 1;
            crate::cmd::more_util::activate_playlist(s, tid, last);
        }
        for (src, name, span) in &sources {
            let Some(piece) = kept.intersect(span) else { continue };
            let cid = s.new_clip_id();
            let at = clip_start.saturating_add(piece.start - kept.start);
            crate::edit::place_clip(s, tid, Clip::audio(cid, name.as_str(), *src, piece.start - span.start, at, piece.len()));
            out.push(cid);
        }
    }
    // Only a take nothing at all is placed from, whose files could all be read, is unused: a kept
    // take's other files stay with it.
    let unused = if sources.is_empty() && problems.is_empty() { unused } else { Vec::new() };
    (out, unused, problems)
}

/// What a take of `len` samples keeps, as (pass index, span of the take, timeline start of that
/// span). The take's first sample belongs `shift` samples before `start` (after it when negative).
/// Without `pass` the take is one span, cut to `selection` (a punch), or to `start` onwards when it
/// began early. With `pass` (loop recording), passes start at the selection, after any pre-roll;
/// each complete pass is kept, and a partial final pass only past its midpoint. The first pass is
/// short at its front when capture began late, and passes that ended before capture began are
/// skipped: at most 1000 are kept from the first one it reached. An empty selection (a pass stopped
/// before it) keeps nothing. The take's files keep all the audio.
fn kept_spans(start: Samples, shift: Samples, len: Samples, pass: Option<Samples>, selection: Option<Range>) -> Vec<(Samples, Range, Samples)> {
    let origin = start.saturating_sub(shift);
    let audio = Range::new(origin, origin.saturating_add(len));
    let span = |on: Range| Range::new(on.start.saturating_sub(origin), on.end.saturating_sub(origin));
    let Some(pass) = pass.filter(|p| *p > 0) else {
        let crop = selection.or_else(|| (shift > 0).then(|| Range::new(start, Samples::MAX)));
        let on = crop.map_or(Some(audio), |c| audio.intersect(&c)).filter(|r| !r.is_empty());
        return on.map(|on| (0, span(on), on.start)).into_iter().collect();
    };
    if selection.is_some_and(|range| range.is_empty()) {
        return Vec::new();
    }
    let loop_start = selection.map_or(start, |range| range.start);
    // Passes that ended before the take's first sample hold nothing and don't count to the limit.
    let first = origin.saturating_sub(loop_start).max(0) / pass;
    let mut kept = Vec::new();
    for index in first..first.saturating_add(1_000) {
        let Some(elapsed) = pass.checked_mul(index) else { break };
        let from = loop_start.saturating_add(elapsed);
        if audio.end.saturating_sub(from) <= pass / 2 {
            break;
        }
        if let Some(on) = audio.intersect(&Range::new(from, from.saturating_add(pass))) {
            let clip_start = on.start.saturating_sub(elapsed);
            let trim = clip_start.saturating_neg().max(0);
            if on.len() > trim {
                kept.push((index, span(Range::new(on.start.saturating_add(trim), on.end)), clip_start.max(0)));
            }
        }
    }
    kept
}

/// Where a take recording from `start` shows while it holds `len` samples, as it would be placed
/// without device timing or the record offset (the placement offset is applied when the take is
/// finished): just the pass under way when loop recording in passes of `pass` (which start at the
/// selection `punch`, after any pre-roll), within the `punch` range otherwise.
/// Returns the timeline position of its first sample and the span it covers.
pub fn live_span(start: Samples, pass: Option<Samples>, punch: Option<Range>, len: Samples) -> Option<(Samples, Range)> {
    let loop_start = punch.map_or(start, |range| range.start);
    let elapsed = start.saturating_add(len).saturating_sub(loop_start).max(0);
    let wrapped = pass.filter(|p| *p > 0).map_or(0, |p| elapsed / p * p);
    let origin = start.saturating_sub(wrapped);
    let span = Range::new(origin, origin.saturating_add(len));
    let range = punch.unwrap_or_else(|| Range::new(if pass.is_some() { loop_start.max(0) } else { 0 }, span.end.max(0)));
    Some((origin, span.intersect(&range)?))
}

#[cfg(test)]
mod record_tests {
    use super::super::{plan_takes, track_beyond_input};
    use super::*;
    use serde_json::json;

    #[test]
    fn a_take_that_began_before_playback_is_moved_earlier_and_cut_at_the_start() {
        // Capture began 128 samples before the sample at 1_000 was heard: the take's sample 128
        // belongs at 1_000, and what came before the start is not placed.
        assert_eq!(kept_spans(1_000, 128, 480, None, None), [(0, Range::new(128, 480), 1_000)]);
        // Without an offset the whole take starts at `start`, as before.
        assert_eq!(kept_spans(1_000, 0, 480, None, None), [(0, Range::new(0, 480), 1_000)]);
        // Capture that began after that moment places the whole take later.
        assert_eq!(kept_spans(1_000, -64, 480, None, None), [(0, Range::new(0, 480), 1_064)]);
    }

    #[test]
    fn a_punch_cuts_the_moved_take_on_the_timeline() {
        // The take covers 872..1_352 on the timeline; the punch keeps 1_100..1_200 of it.
        let punch = Some(Range::new(1_100, 1_200));
        assert_eq!(kept_spans(1_000, 128, 480, None, punch), [(0, Range::new(228, 328), 1_100)]);
        // A punch the moved take does not reach keeps nothing.
        assert_eq!(kept_spans(1_000, 128, 100, None, punch), []);
    }

    #[test]
    fn a_take_may_begin_before_the_session_start_and_is_cut_at_the_record_start() {
        assert_eq!(kept_spans(50, 128, 480, None, None), [(0, Range::new(128, 480), 50)]);
    }

    #[test]
    fn loop_passes_follow_the_moved_take() {
        // Passes of 400 from 1_000; the take's sample 100 is the loop start.
        let passes = kept_spans(1_000, 100, 1_300, Some(400), None);
        assert_eq!(passes, [(0, Range::new(100, 500), 1_000), (1, Range::new(500, 900), 1_000), (2, Range::new(900, 1_300), 1_000)]);
        // A last pass that doesn't get past its middle is dropped, as without an offset.
        assert_eq!(kept_spans(1_000, 100, 1_500, Some(400), None).len(), 3);
        assert_eq!(kept_spans(1_000, 100, 1_501, Some(400), None).len(), 4);
        // Capture that began late leaves the first pass short at its front.
        assert_eq!(kept_spans(1_000, -40, 800, Some(400), None)[0], (0, Range::new(0, 360), 1_040));
    }

    #[test]
    fn loop_passes_of_a_moved_take_start_at_the_loop_after_the_pre_roll() {
        // Pre-roll from 700, the loop 1_000..1_400; the take's sample 100 was played at 700.
        let selection = Some(Range::new(1_000, 1_400));
        let passes = kept_spans(700, 100, 1_200, Some(400), selection);
        assert_eq!(passes, [(0, Range::new(400, 800), 1_000), (1, Range::new(800, 1_200), 1_000)]);
        // Capture that began 350 samples late missed the front of the first pass.
        assert_eq!(kept_spans(700, -350, 350, Some(400), selection), [(0, Range::new(0, 350), 1_050)]);
        // Stopped in the pre-roll: the range is cut to nothing, whatever the offset moves into it.
        assert_eq!(kept_spans(700, -900, 1_200, Some(400), Some(Range::new(1_000, 1_000))), []);
    }

    #[test]
    fn the_pass_limit_counts_from_the_first_pass_that_reaches_the_take() {
        // A 65-sample loop and capture 96 000 samples late (record offset at its limit, no device
        // timing): the first 1476 rounds end before the take's first sample. The 1000-pass limit
        // counts from the round the take reaches, so the take is still placed.
        let passes = kept_spans(0, -96_000, 650, Some(65), None);
        assert_eq!(passes.first(), Some(&(1_476, Range::new(0, 5), 60)));
        assert_eq!(passes.len(), 11);
        assert_eq!(passes.last().map(|p| p.1), Some(Range::new(590, 650)));
    }

    #[test]
    fn capture_that_began_over_a_pass_late_keeps_its_first_pass_on_the_playlist_in_use() {
        // Passes of 400 from 1_000, capture 500 samples late: pass 0 holds nothing, pass 1 is the
        // take's first 300 samples and pass 2 the rest.
        assert_eq!(kept_spans(1_000, -500, 700, Some(400), None), [(1, Range::new(0, 300), 1_100), (2, Range::new(300, 700), 1_000)]);
        let dir = std::env::temp_dir().join(format!("soundcraft-late-loop-take-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let take = dir.join("Audio Files/Vox_01.wav");
        write_take(&take, 700);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let plan =
            Recording { start: 1_000, pass: Some(400), punch: None, placement_offset: -500, record_offset: 0, rate: 48_000, takes: Vec::new() };
        place_recording(&mut e, &plan, vec![(vox, take)]);
        let t = |n: &str, start, len, at| (n.to_string(), start, len, at);
        assert_eq!(passes(&e, vox), [vec![t("Vox_01", 1_100, 300, 0)], vec![t("Vox_01", 1_000, 400, 300)]]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take file in a folder that can't be searched any more is still there: it is reported, not
    /// passed over as missing. One that is gone already is passed over.
    #[cfg(unix)]
    #[test]
    fn a_take_file_that_cannot_be_reached_is_reported_not_passed_over() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Takes");
        std::fs::create_dir(&folder).unwrap();
        let take = folder.join("Vox_01.wav");
        std::fs::write(&take, b"RIFF").unwrap();
        let e = Engine::default();
        assert!(delete_takes(&e, &[folder.join("gone.wav")]).is_empty(), "a file that is gone is not a failure");
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o600)).unwrap();
        // Root reaches it all the same: then there is nothing to test here.
        let reachable = std::fs::metadata(&take).is_ok();
        let left = if reachable { Vec::new() } else { delete_takes(&e, std::slice::from_ref(&take)) };
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        if reachable {
            return;
        }
        assert!(take.exists());
        assert!(left.len() == 1 && left[0].contains("Vox_01.wav"), "{left:?}");
    }

    fn armed(e: &mut Engine, name: &str, format: &str, input: &str) -> TrackId {
        let id = e.execute("track.new", &json!({"name": name, "format": format})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute("track.input", &json!({"tracks": [id], "input": input})).unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [id], "value": true})).unwrap();
        TrackId(id)
    }

    fn write_take(path: &Path, frames: usize) {
        let mut bytes = craft_audio::wav_float_header(48_000, 1, frames as u64).unwrap();
        bytes.extend((0..frames).flat_map(|i| (i as f32 / frames as f32 - 0.5).to_le_bytes()));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// A take file already gone is not a failure; one that can't be looked at is reported, not taken for gone.
    #[test]
    fn deleting_takes_ignores_only_what_is_gone() {
        let dir = std::env::temp_dir().join(format!("soundcraft-delete-takes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let e = Engine::default();
        let (kept, gone) = (dir.join("kept.wav"), dir.join("gone.wav"));
        write_take(&kept, 10);
        assert!(delete_takes(&e, &[kept.clone(), gone]).is_empty(), "a missing file is not an error");
        assert!(!kept.exists());
        // Below a file, not a folder: not "not found", whoever runs the test.
        #[cfg(unix)]
        {
            write_take(&kept, 10);
            let left = delete_takes(&e, &[kept.join("take.wav")]);
            assert_eq!(left.len(), 1, "{left:?}");
            assert!(left[0].contains("take.wav"), "{left:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A replacement input (a fallback) must be refused for a track on a channel it does not have,
    /// which `plan_takes` would wrap into the device's range (a mono input records its one channel
    /// for a track on "In 3").
    #[test]
    fn a_track_on_a_channel_the_input_lacks_is_found() {
        let mut e = Engine::default();
        assert_eq!(track_beyond_input(&e, 1), None, "no track is armed");
        let vox = armed(&mut e, "Vox", "mono", "In 3");
        assert_eq!(plan_takes(&e, &std::env::temp_dir(), 1).unwrap()[0].1, vec![0], "wrapped onto the one channel");
        assert_eq!(track_beyond_input(&e, 1), Some(("Vox".to_string(), 3)));
        assert_eq!(track_beyond_input(&e, 2), Some(("Vox".to_string(), 3)));
        assert_eq!(track_beyond_input(&e, 3), None, "exactly the channels it needs");
        // A stereo track on In 2-3 needs three channels too.
        e.execute("mix.record_arm", &json!({"tracks": [vox.0], "value": false})).unwrap();
        armed(&mut e, "Gtr", "stereo", "In 2-3");
        assert_eq!(track_beyond_input(&e, 2), Some(("Gtr".to_string(), 3)));
        assert_eq!(track_beyond_input(&e, 3), None);
        // A track with no input records silence and needs no channel.
        let silent = armed(&mut e, "Quiet", "mono", "In 1");
        let gtr = e.session().tracks[1].id;
        e.execute("mix.record_arm", &json!({"tracks": [gtr.0], "value": false})).unwrap();
        e.execute("track.input", &json!({"tracks": [silent.0], "input": "none"})).unwrap();
        assert_eq!(track_beyond_input(&e, 1), None);
    }

    #[test]
    fn disk_allocation_routes_distinct_takes_and_survives_session_save() {
        let dir = std::env::temp_dir().join(format!("soundcraft-allocation-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let drive_a = dir.join("drive-a");
        let drive_b = dir.join("drive-b");
        std::fs::create_dir_all(&drive_a).unwrap();
        std::fs::create_dir_all(&drive_b).unwrap();
        let mut e = Engine::default();
        let a = armed(&mut e, "A", "mono", "In 1");
        let b = armed(&mut e, "B", "mono", "In 2");
        e.execute("setup.disk_allocation", &json!({"path": drive_a})).unwrap();
        e.execute("setup.disk_allocation", &json!({"track": b.0, "path": drive_b})).unwrap();
        let session = dir.join("session/Song.scraft");
        save_session(&mut e, &session.to_string_lossy()).unwrap();
        let mut reopened = Engine::default();
        super::super::open_session(&mut reopened, &session).unwrap();
        // Record enable is deliberately runtime-only. Re-arm without changing
        // the persisted input routes or either recording destination.
        assert!(plan_takes(&reopened, &dir, 2).unwrap().is_empty());
        reopened.execute("mix.record_arm", &json!({"tracks":[a.0,b.0],"value":true})).unwrap();
        let takes = plan_takes(&reopened, &dir.join("unsaved"), 2).unwrap();
        assert_eq!(takes, vec![(a, vec![0], drive_a.join("A_01.wav")), (b, vec![1], drive_b.join("B_01.wav"))]);
        for (index, (_, _, path)) in takes.iter().enumerate() {
            write_take(path, 48 * (index + 1));
        }
        let armed_files: Vec<_> = takes.iter().map(|(track, _, path)| Take { track: *track, path: path.clone(), channels: 1 }).collect();
        super::super::bind_take_destinations(&mut reopened, &armed_files, &dir);
        reopened.execute("setup.disk_allocation", &json!({"path":null})).unwrap();
        let clips = add_recording(&mut reopened, 96, takes.iter().map(|(id, _, path)| (*id, path.clone())).collect(), None);
        assert_eq!(clips.len(), 2);
        assert_eq!(reopened.session().sources.iter().map(|s| s.frames).collect::<Vec<_>>(), vec![48, 96]);
        save_session(&mut reopened, &session.to_string_lossy()).unwrap();
        let mut saved = Engine::default();
        assert!(super::super::open_session(&mut saved, &session).unwrap().is_empty());
        assert_eq!(PathBuf::from(&saved.session().sources[0].path), drive_a.join("A_01.wav"));
        assert!(drive_a.join("A_01.wav").is_file());
        assert!(drive_b.join("B_01.wav").is_file());
        assert!(!dir.join("session/Audio Files").exists());
        assert_eq!(plan_takes(&reopened, &dir, 2).unwrap()[0].2, dir.join("session/Audio Files/A_03.wav"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_allocation_inherits_resolves_and_resets_without_shortening_paths() {
        let mut e = Engine::default();
        let id = armed(&mut e, "A", "mono", "In 1");
        let base = std::env::temp_dir().join("soundcraft-relative-allocation");
        assert_eq!(plan_takes(&e, &base, 1).unwrap()[0].2, base.join("Audio Files/A_01.wav"));
        let long_path = ["a".repeat(80), "b".repeat(80), "c".repeat(80)].join("/");
        e.execute("setup.disk_allocation", &json!({"path": long_path})).unwrap();
        assert_eq!(plan_takes(&e, &base, 1).unwrap()[0].2, base.join(&long_path).join("A_01.wav"));
        e.execute("setup.disk_allocation", &json!({"track": id.0, "path": "Custom Takes"})).unwrap();
        assert_eq!(plan_takes(&e, &base, 1).unwrap()[0].2, base.join("Custom Takes/A_01.wav"));
        e.execute("setup.disk_allocation", &json!({"track": id.0, "path": null})).unwrap();
        assert_eq!(plan_takes(&e, &base, 1).unwrap()[0].2, base.join(&long_path).join("A_01.wav"));
        e.execute("setup.disk_allocation", &json!({"path": null})).unwrap();
        assert_eq!(plan_takes(&e, &base, 1).unwrap()[0].2, base.join("Audio Files/A_01.wav"));
        let before = e.session().clone();
        for path in [json!(true), json!("bad\u{0}path"), json!("x".repeat(32_769))] {
            assert!(e.execute("setup.disk_allocation", &json!({"path": path})).is_err());
            assert_eq!(e.session(), &before);
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn disk_allocation_yields_to_a_media_folder_and_resets() {
        let root = tempfile::tempdir().unwrap();
        let mut e = Engine::default();
        let id = armed(&mut e, "Vox", "mono", "In 1");
        let unavailable = root.path().join("Offline");
        e.execute("setup.disk_allocation", &json!({"path":unavailable})).unwrap();
        e.media_catalog.enabled = true;
        e.media_catalog.folders = vec![root.path().to_owned()];
        e.media_catalog.record_to = Some(root.path().to_owned());
        let plan = plan_takes(&e, root.path(), 1).unwrap();
        let path = take_into(&record_folder(&e).unwrap().unwrap(), &plan[0].2);
        assert_eq!(path.parent(), Some(root.path()));
        assert!(!unavailable.exists());
        e.media_catalog.enabled = false;
        assert!(plan_takes(&e, root.path(), 1).is_err());
        e.execute("setup.disk_allocation", &json!({"path":" "})).unwrap();
        let plan = plan_takes(&e, root.path(), 1).unwrap();
        super::super::prepare_take_folder(&e, id, &plan[0].2).unwrap();
        assert!(root.path().join("Audio Files").is_dir());
    }

    #[test]
    fn confined_allocation_checks_the_session_and_stays_bound_after_save_as() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("Takes");
        std::fs::create_dir(&dest).unwrap();
        let mut e = Engine::default();
        armed(&mut e, "Vox", "mono", "In 1");
        e.path = Some(root.path().join("First.scraft").to_string_lossy().into_owned());
        let roots = crate::file_access::AutomationRoots::new(&[], &[root.path()]).unwrap();
        crate::file_access::confine(roots.as_ref(), || e.execute("setup.disk_allocation", &json!({"path":"Takes"}))).unwrap();
        e.path = Some(root.path().join("other/Second.scraft").to_string_lossy().into_owned());
        assert_eq!(plan_takes(&e, root.path(), 1).unwrap()[0].2, dest.join("Vox_01.wav"));
    }

    #[test]
    fn first_save_gathers_relative_allocations_out_of_temporary_storage() {
        for save_while_recording in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let mut e = Engine::default();
            let track = armed(&mut e, "Vox", "mono", "In 1");
            e.execute("setup.disk_allocation", &json!({"path":"Takes"})).unwrap();
            let path = plan_takes(&e, root.path(), 1).unwrap()[0].2.clone();
            let take = Take { track, path: path.clone(), channels: 1 };
            super::super::bind_take_destinations(&mut e, &[take], root.path());
            write_take(&path, 48);
            if save_while_recording {
                save_session(&mut e, root.path().join("Saved/Song.scraft").to_str().unwrap()).unwrap();
            }
            assert_eq!(add_recording(&mut e, 0, vec![(track, path.clone())], None).len(), 1);
            let song = root.path().join("Saved/Song.scraft");
            save_session(&mut e, song.to_str().unwrap()).unwrap();
            std::fs::remove_file(path).unwrap();
            let mut saved = Engine::default();
            assert!(super::super::open_session(&mut saved, &song).unwrap().is_empty());
            assert_eq!(saved.session().sources[0].frames, 48);
        }
    }

    #[test]
    fn a_temporary_take_unreadable_at_stop_after_first_save_keeps_its_plan() {
        let root = tempfile::tempdir().unwrap();
        let mut e = Engine::default();
        let track = armed(&mut e, "Vox", "mono", "In 1");
        e.execute("setup.disk_allocation", &json!({"path":"Takes"})).unwrap();
        let path = plan_takes(&e, root.path(), 1).unwrap()[0].2.clone();
        let plan = Recording {
            start: 100,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48000,
            takes: vec![Take { track, path: path.clone(), channels: 1 }],
        };
        super::super::bind_take_destinations(&mut e, &plan.takes, root.path());
        save_session(&mut e, root.path().join("Saved/Song.scraft").to_str().unwrap()).unwrap();
        let (_, retry) = finish_recording_keeping(&mut e, &plan, vec![(track, path.clone())]);
        assert_eq!(retry.as_ref(), Some(&plan));
        write_take(&path, 48);
        let second = take_part(&path, 2);
        let parts = vec![(track, path.clone()), (track, second.clone())];
        let (placed, retry) = finish_recording_keeping(&mut e, &plan, parts.clone());
        assert!(placed.clips.is_empty() && e.session().sources.is_empty() && path.is_file());
        assert_eq!(retry.as_ref(), Some(&plan));
        write_take(&second, 24);
        let (placed, retry) = finish_recording_keeping(&mut e, &plan, parts);
        assert!(retry.is_none());
        assert_eq!(placed.clips.len(), 2);
        assert_eq!(e.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect::<Vec<_>>(), [(100, 48), (148, 24)]);
    }

    #[cfg(unix)]
    #[test]
    fn an_allocation_on_an_absent_mount_refuses_the_folder_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Drive");
        std::fs::create_dir(&folder).unwrap();
        let mut e = Engine::default();
        let track = armed(&mut e, "Vox", "mono", "In 1");
        e.execute("setup.disk_allocation", &json!({"path": folder})).unwrap();
        let planned = plan_takes(&e, dir.path(), 1).unwrap();
        // The session last saw a volume mounted on this directory. The empty
        // directory itself is still writable, but now lives on its parent's disk.
        let flags = &mut e.session_mut().edit.flags;
        flags.retain(|f| !f.starts_with("disk.root.mount="));
        flags.insert(format!("disk.root.mount={}", folder.display()));
        let error = plan_takes(&e, dir.path(), 1).unwrap_err().to_string();
        assert!(error.contains("Vox") && error.contains("Drive"), "{error}");
        assert!(crate::io::prepare_take_folder(&e, track, &planned[0].2).is_err());
        assert!(std::fs::read_dir(&folder).unwrap().next().is_none());
        e.execute("setup.disk_allocation", &json!({"track":track.0,"path":folder})).unwrap();
        assert!(plan_takes(&e, dir.path(), 1).is_ok(), "a track override uses its own drive");
        e.execute("setup.disk_allocation", &json!({"track":track.0,"path":null})).unwrap();
        assert!(plan_takes(&e, dir.path(), 1).is_err());
        e.execute("setup.disk_allocation", &json!({"path":folder})).unwrap();
        assert!(plan_takes(&e, dir.path(), 1).is_ok(), "reselection accepts the current drive");
    }

    #[test]
    fn unavailable_allocated_folder_refuses_the_whole_recording_plan() {
        let dir = std::env::temp_dir().join(format!("soundcraft-offline-allocation-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        armed(&mut e, "Available", "mono", "In 1");
        let offline = armed(&mut e, "Offline", "mono", "In 2");
        e.execute("setup.disk_allocation", &json!({"track": offline.0, "path": dir})).unwrap();
        let error = plan_takes(&e, &dir.join("session"), 2).unwrap_err().to_string();
        assert!(error.contains("Offline") && error.contains("recording folder is unavailable"), "{error}");
        assert!(!dir.exists(), "planning must not recreate an unavailable allocated folder");
    }
    #[test]
    fn armed_tracks_get_new_take_files_used_in_place() {
        let dir = std::env::temp_dir().join(format!("soundcraft-takes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 2");
        let gtr = armed(&mut e, "Gtr", "stereo", "In 3-4");
        write_take(&dir.join("Audio Files/Vox_01.wav"), 10);
        let plan = plan_takes(&e, &dir, 4).unwrap();
        assert_eq!(plan, vec![(vox, vec![1], dir.join("Audio Files/Vox_02.wav")), (gtr, vec![2, 3], dir.join("Audio Files/Gtr_01.wav"))]);
        assert_eq!(plan_takes(&e, &dir, 2).unwrap()[1].1, vec![0, 1]);

        let session = dir.join("Song.scraft").to_string_lossy().into_owned();
        e.execute("session.save_as", &json!({"path": session})).unwrap();
        write_take(&plan[0].2, 4_800);
        let clips = add_recording(&mut e, 96_000, vec![(vox, plan[0].2.clone())], None);
        let clip = e.session().find_clip(clips[0]).unwrap().1.clone();
        assert_eq!((clip.start, clip.length), (96_000, 4_800));
        assert_eq!(save_session(&mut e, &session).unwrap(), 0);
        let src = e.session().sources.last().unwrap().clone();
        assert_eq!((src.name.as_str(), src.path.as_str(), src.unsaved, src.frames), ("Vox_02", "Audio Files/Vox_02.wav", false, 4_800));
        e.execute("edit.undo", &json!({})).unwrap();
        assert!(e.session().find_clip(clips[0]).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The session file holds a take only once it is saved after the take was placed.
    #[test]
    fn a_recording_is_unsaved_until_the_session_is_saved_with_it() {
        let dir = std::env::temp_dir().join(format!("soundcraft-unsaved-take-{}", std::process::id()));
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let session = dir.join("Song.scraft").to_string_lossy().into_owned();
        std::fs::create_dir_all(&dir).unwrap();
        e.execute("session.save_as", &json!({"path": session})).unwrap();
        e.execute("mix.mute", &json!({"tracks": [vox.0]})).unwrap();
        assert!(!e.has_unsaved_recording(), "another change isn't a recording");

        let take = dir.join("Audio Files/Vox_01.wav");
        write_take(&take, 4_800);
        add_recording(&mut e, 0, vec![(vox, take)], None);
        assert!(e.has_unsaved_recording());
        e.execute("edit.undo", &json!({})).unwrap();
        assert!(!e.has_unsaved_recording(), "undone, there is no take to lose");
        e.execute("edit.redo", &json!({})).unwrap();
        assert!(e.has_unsaved_recording());
        save_session(&mut e, &session).unwrap();
        assert!(!e.has_unsaved_recording());
        e.execute("mix.mute", &json!({"tracks": [vox.0]})).unwrap();
        assert!(e.is_dirty() && !e.has_unsaved_recording(), "a later change leaves the saved take alone");

        // Saved without the take, which Undo then brings back.
        let sources: Vec<u64> = e.session().sources.iter().map(|s| s.id.0).collect();
        e.execute("clip.clear", &json!({"sources": sources, "with_clips": true})).unwrap();
        save_session(&mut e, &session).unwrap();
        assert!(!e.has_unsaved_recording());
        e.execute("edit.undo", &json!({})).unwrap();
        assert!(e.has_unsaved_recording(), "the file was saved without it");
        save_session(&mut e, &session).unwrap();
        assert!(!e.has_unsaved_recording());

        // Undo takes back the ids too, and the next take gets them again.
        while !e.session().sources.is_empty() {
            assert!(e.undo());
        }
        let next = dir.join("Audio Files/Vox_02.wav");
        write_take(&next, 4_800);
        add_recording(&mut e, 0, vec![(vox, next)], None);
        assert!(e.has_unsaved_recording(), "taken for the one saved before");
        assert!(e.undo());
        e.execute("file.import_audio", &json!({"path": dir.join("Audio Files/Vox_01.wav")})).unwrap();
        assert!(e.is_dirty() && !e.has_unsaved_recording(), "an import isn't a recording");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_loop_take_becomes_one_clip_per_pass_and_autosaves_in_place() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-take-{}", std::process::id()));
        let path = dir.join("Audio Files/Vox_01.wav");
        write_take(&path, 1_050);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        assert_eq!(add_recording(&mut e, 1_000, vec![(vox, path.clone())], Some(400)).len(), 3);
        assert_eq!(save_copy(&e, &dir.join("Untitled.scraft").to_string_lossy()).unwrap(), 0);
        let t = e.session().track(vox).unwrap();
        let passes: Vec<_> = t.playlists.iter().flat_map(|p| p.clips.iter().map(|c| (c.source_offset(), c.start, c.length))).collect();
        assert_eq!(passes, vec![(0, 1_000, 400), (400, 1_000, 400), (800, 1_000, 250)]);
        assert_eq!((t.active_playlist, t.playlists[2].name.as_str()), (2, "Vox.03"));
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(e.session().track(vox).unwrap().playlists.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn toggle_recent_playlist_shows_the_pass_before_the_last_of_a_loop_take() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-toggle-{}", std::process::id()));
        let path = dir.join("Audio Files/Vox_01.wav");
        write_take(&path, 1_050);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        add_recording(&mut e, 1_000, vec![(vox, path)], Some(400));
        e.execute("track.toggle_recent_playlist", &json!({"tracks": [vox]})).unwrap();
        assert_eq!(e.session().track(vox).unwrap().active_playlist, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn punching_in_keeps_the_material_around_the_punch_range() {
        let dir = std::env::temp_dir().join(format!("soundcraft-punch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let base = dir.join("Audio Files/Base.wav");
        let take = dir.join("Audio Files/Take.wav");
        write_take(&base, 3_000);
        write_take(&take, 1_000);
        add_recording(&mut e, 0, vec![(vox, base)], None);
        let plan = Recording {
            start: 1_000,
            pass: None,
            punch: Some(Range::new(1_400, 1_600)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track: vox, path: take.clone(), channels: 1 }],
        };
        place_recording(&mut e, &plan, vec![(vox, take)]);
        let clips: Vec<_> = e.session().track(vox).unwrap().clips().iter().map(|c| (c.start, c.length, c.source_offset())).collect();
        assert_eq!(clips, vec![(0, 1_400, 0), (1_400, 200, 400), (1_600, 1_400, 1_600)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// New Playlist, Record, and Undo during the pass: the take must not land on the playlist
    /// before it, over the take that is already there.
    #[test]
    fn an_undo_during_a_pass_keeps_the_take_off_the_previous_playlist() {
        let dir = std::env::temp_dir().join(format!("soundcraft-undo-playlist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let (first, second) = (dir.join("Audio Files/Vox_01.wav"), dir.join("Audio Files/Vox_02.wav"));
        write_take(&first, 4_800);
        write_take(&second, 4_800);
        let kept = add_recording(&mut e, 0, vec![(vox, first)], None)[0];
        e.execute("track.playlist_new", &json!({"tracks": [vox.0]})).unwrap();
        e.transport.recording = true;
        let refused = e.execute("edit.undo", &json!({}));
        assert!(matches!(refused, Err(EngineError::Disabled(_, _))), "undoing New Playlist waits for Stop: {refused:?}");
        e.transport.recording = false;
        add_recording(&mut e, 0, vec![(vox, second)], None);
        let playlists = &e.session().track(vox).unwrap().playlists;
        let lengths: Vec<i64> = playlists.iter().flat_map(|p| p.clips.iter()).filter(|c| c.id == kept).map(|c| c.length).collect();
        assert_eq!(lengths, vec![4_800], "the first take is still on its playlist");
        // Choosing the first playlist again during the next pass, by name, with Toggle Recent
        // Playlist or Show Target Playlist, waits for Stop too.
        e.transport.recording = true;
        let one = json!({"tracks": [vox.0]});
        for (id, params) in [
            ("track.playlist_select", json!({"tracks": [vox.0], "index": 0})),
            ("track.toggle_recent_playlist", one.clone()),
            ("track.show_target_playlist", one.clone()),
        ] {
            assert!(e.blocked_while_recording(id), "{id}: the menu item is greyed out");
            assert!(matches!(e.execute(id, &params), Err(EngineError::Disabled(_, _))), "{id} waits for Stop");
        }
        let track = e.session().track(vox).unwrap();
        assert_eq!((track.active_playlist, track.playlists.len()), (1, 2));
        // New Playlist and Duplicate Playlist go on during a pass: each take lands on the new
        // playlist, and the takes before stay whole on theirs.
        let second_kept = e.session().track(vox).unwrap().playlists[1].clips[0].id;
        for (n, id) in ["track.playlist_new", "track.playlist_duplicate"].into_iter().enumerate() {
            e.transport.recording = true;
            assert!(!e.blocked_while_recording(id), "{id}");
            e.execute(id, &one).unwrap();
            e.transport.recording = false;
            let take = dir.join(format!("Audio Files/Vox_{:02}.wav", n + 3));
            write_take(&take, 2_400);
            let placed = add_recording(&mut e, 0, vec![(vox, take)], None);
            let track = e.session().track(vox).unwrap();
            assert_eq!((track.active_playlist, track.playlists.len()), (n + 2, n + 3), "{id}: the take is on the new playlist");
            assert!(track.playlists[n + 2].clips.iter().any(|c| placed.contains(&c.id)), "{id}");
            for (playlist, clip) in [(0, kept), (1, second_kept)] {
                let lengths: Vec<i64> = track.playlists[playlist].clips.iter().filter(|c| c.id == clip).map(|c| c.length).collect();
                assert_eq!(lengths, vec![4_800], "{id}: the take on playlist {playlist} is still whole");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_punch_that_misses_the_take_leaves_the_session_alone() {
        let dir = std::env::temp_dir().join(format!("soundcraft-punch-miss-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let take = dir.join("Audio Files/Take.wav");
        write_take(&take, 1_000);
        let shared = add_source(
            e.session_mut(),
            "Take",
            AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 100]] },
            Some(&take.to_string_lossy()),
            FileFormat::Wav,
        );
        let sources = e.session().sources.len();
        let pool = e.session().pool.len();
        let plan = Recording {
            start: 1_000,
            pass: None,
            punch: Some(Range::new(5_000, 6_000)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track: vox, path: take.clone(), channels: 1 }],
        };
        let placed = place_recording(&mut e, &plan, vec![(vox, take)]);
        assert!(placed.clips.is_empty());
        assert_eq!(e.session().sources.len(), sources);
        assert_eq!(e.session().pool.len(), pool);
        assert!(e.session().sources.iter().any(|x| x.id == shared));
        assert!(e.session().pool.contains(shared));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A pass stopped in the pre-roll leaves no take file behind; a pass that reached the punch
    /// keeps its file as the source of its clip, and a file the session already uses stays.
    #[test]
    fn finishing_a_pass_removes_only_the_take_files_it_keeps_nothing_from() {
        let dir = std::env::temp_dir().join(format!("soundcraft-pre-roll-stop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        e.execute("session.save_as", &json!({"path": dir.join("Song.scraft").to_string_lossy()})).unwrap();
        let plan = |start: Samples, path: &Path| Recording {
            start,
            pass: None,
            punch: Some(Range::new(5_000, 6_000)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track: vox, path: path.to_path_buf(), channels: 1 }],
        };

        // Stopped 2,000 samples into a pre-roll that runs from 1,000 to the punch-in at 5,000.
        let early = dir.join("Audio Files/Vox_01.wav");
        write_take(&early, 2_000);
        assert!(finish_recording(&mut e, &plan(1_000, &early), vec![(vox, early.clone())]).clips.is_empty());
        assert!(!early.exists(), "the pre-roll take is removed");

        // Stopped past the punch-in: the file is the source of the clip and stays.
        let kept = dir.join("Audio Files/Vox_02.wav");
        write_take(&kept, 4_500);
        assert_eq!(finish_recording(&mut e, &plan(1_000, &kept), vec![(vox, kept.clone())]).clips.len(), 1);
        assert!(kept.exists(), "a take with a clip stays");

        // Saved, the session names that file relative to its folder. A pass that keeps nothing
        // from it (it misses the punch) still leaves it, as the session uses it.
        e.execute("session.save", &json!({})).unwrap();
        assert!(finish_recording(&mut e, &plan(10_000, &kept), vec![(vox, kept.clone())]).clips.is_empty());
        assert!(kept.exists(), "a file the session uses as a source stays");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take with a clip in its second file keeps its first, pre-roll-only file: recovering an
    /// interrupted session finds a take from its first file on.
    #[test]
    fn a_kept_take_keeps_its_pre_roll_only_files() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-part-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let first = plan_takes(&e, &dir, 2).unwrap()[0].2.clone();
        let part = take_part(&first, 2);
        write_take(&first, 1_000);
        write_take(&part, 1_000);
        let plan = Recording {
            start: 0,
            pass: None,
            punch: Some(Range::new(1_200, 1_800)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track: vox, path: first.clone(), channels: 1 }],
        };
        assert_eq!(finish_recording(&mut e, &plan, vec![(vox, first.clone()), (vox, part.clone())]).clips.len(), 1);
        assert!(first.exists() && part.exists(), "both files of the kept take stay");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take outside a punch that the record offset moves wholly before the record start places
    /// nothing and says so, but its file stays on disk; one that keeps a sample, or held nothing,
    /// is not reported, and neither is one the measured timing alone moved there.
    #[test]
    fn a_take_the_offset_moves_before_the_record_start_is_told_apart() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-before-start-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        // The measured offset is `measured`; the placement offset is that less the record offset.
        let plan = |measured: Samples, record_offset: Samples, path: &Path| Recording {
            start: 1_000,
            pass: None,
            punch: None,
            placement_offset: measured - record_offset,
            record_offset,
            rate: 48_000,
            takes: vec![Take { track: vox, path: path.to_path_buf(), channels: 1 }],
        };
        let early = dir.join("Vox_01.wav");
        write_take(&early, 1_000);
        let done = finish_recording(&mut e, &plan(0, -1_000, &early), vec![(vox, early.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset == [early.clone()], "the whole take precedes the record start");
        assert!(early.exists(), "its file stays: a mistyped offset must not cost the recording, which Undo can't bring back");

        let kept = dir.join("Vox_02.wav");
        write_take(&kept, 1_000);
        let done = finish_recording(&mut e, &plan(0, -999, &kept), vec![(vox, kept.clone())]);
        assert!(done.clips.len() == 1 && done.kept_for_offset.is_empty(), "its last sample is kept");

        let empty = dir.join("Vox_03.wav");
        write_take(&empty, 0);
        let done = finish_recording(&mut e, &plan(0, -1_000, &empty), vec![(vox, empty.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset.is_empty(), "a take that held nothing is not blamed on the offset");

        // The devices' timing alone put it all before the start: it held only what came before
        // playback reached the record start, as a pre-roll stop does, and is removed.
        let measured = dir.join("Vox_04.wav");
        write_take(&measured, 1_000);
        let done = finish_recording(&mut e, &plan(1_000, 0, &measured), vec![(vox, measured.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset.is_empty());
        assert!(!measured.exists(), "nothing the offset could have changed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A punch that a positive record offset (set wrong: +96,000, 2 s at 48 kHz) moves wholly past
    /// the punch range keeps nothing, but would have kept the punch without the offset: its file
    /// stays and the take is reported. A pass stopped in the pre-roll, which keeps nothing with
    /// or without the offset, still leaves no file.
    #[test]
    fn a_punch_the_offset_moves_past_its_range_keeps_its_file() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-punch-offset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let plan = |start: Samples, record_offset: Samples, path: &Path| Recording {
            start,
            pass: None,
            punch: Some(Range::new(48_000, 96_000)),
            placement_offset: -record_offset,
            record_offset,
            rate: 48_000,
            takes: vec![Take { track: vox, path: path.to_path_buf(), channels: 1 }],
        };
        // A 1 s punch from the punch-in.
        let punch = dir.join("Audio Files/Vox_01.wav");
        write_take(&punch, 48_000);
        let done = finish_recording(&mut e, &plan(48_000, 96_000, &punch), vec![(vox, punch.clone())]);
        assert!(done.clips.is_empty(), "the take lands after the punch range");
        assert_eq!(done.kept_for_offset, vec![punch.clone()]);
        assert!(punch.exists(), "the offset moved it out: the recording stays on disk");

        // Stopped 0.5 s before the punch-in (at 24,000, after a pre-roll from 0) with -96,000: the
        // punch tail kept the input open 96,000 samples longer, so the file holds 120,000, and
        // the Stop cut the punch range to nothing at the punch-in. Removed, not kept for the
        // offset.
        let before = dir.join("Audio Files/Vox_02.wav");
        write_take(&before, 120_000);
        let mut stopped = plan(0, -96_000, &before);
        stopped.punch = Some(Range::new(48_000, 48_000));
        let done = finish_recording(&mut e, &stopped, vec![(vox, before.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset.is_empty(), "the tail the offset added is not counted");
        assert!(!before.exists(), "a pre-roll stop with a negative offset still cleans up");

        // Punched through with -96,000, but the input went away 4,000 samples into the tail: the
        // take holds the pre-roll, the whole punch and a little of the tail, which the offset
        // moves wholly before the punch-in. Without the offset it holds the punch: kept.
        let short = dir.join("Audio Files/Vox_04.wav");
        write_take(&short, 100_000);
        let done = finish_recording(&mut e, &plan(0, -96_000, &short), vec![(vox, short.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset == vec![short.clone()] && short.exists());

        // Stopped 20,000 samples into a pre-roll from 0: before the punch-in with the offset or
        // without it, so the file is removed as before.
        let preroll = dir.join("Audio Files/Vox_03.wav");
        write_take(&preroll, 20_000);
        let done = finish_recording(&mut e, &plan(0, 10_000, &preroll), vec![(vox, preroll.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset.is_empty());
        assert!(!preroll.exists(), "a pre-roll stop still cleans up");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A loop recording that a negative record offset (-96,000) moves past every pass it held keeps
    /// no pass, but would have kept one without the offset: its file stays and the take is
    /// reported.
    #[test]
    fn a_loop_the_offset_moves_past_its_passes_keeps_its_file() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-loop-offset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let plan = |record_offset: Samples, path: &Path| Recording {
            start: 0,
            pass: Some(48_000),
            punch: None,
            placement_offset: -record_offset,
            record_offset,
            rate: 48_000,
            takes: vec![Take { track: vox, path: path.to_path_buf(), channels: 1 }],
        };
        // Stopped 1.9 s in: a pass and most of a second.
        let looped = dir.join("Audio Files/Vox_01.wav");
        write_take(&looped, 91_200);
        let done = finish_recording(&mut e, &plan(-96_000, &looped), vec![(vox, looped.clone())]);
        assert!(done.clips.is_empty(), "every pass the take held is before its first sample");
        assert_eq!(done.kept_for_offset, vec![looped.clone()]);
        assert!(looped.exists(), "the offset moved it out: the recording stays on disk");

        // Without the offset the same take keeps its passes.
        let plain = dir.join("Audio Files/Vox_02.wav");
        write_take(&plain, 91_200);
        let done = finish_recording(&mut e, &plan(0, &plain), vec![(vox, plain.clone())]);
        assert!(!done.clips.is_empty() && done.kept_for_offset.is_empty() && plain.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take name with a later part left on disk is not planned again: the recorder couldn't go
    /// on into the part that is still there. With every name taken, planning says so instead of
    /// handing out a name already in use.
    #[test]
    fn take_names_in_use_are_skipped_and_running_out_is_an_error() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        armed(&mut e, "Vox", "mono", "In 1");
        let first = plan_takes(&e, &dir, 2).unwrap()[0].2.clone();
        write_take(&take_part(&first, 2), 10);
        let next = plan_takes(&e, &dir, 2).unwrap()[0].2.clone();
        assert_ne!(next, first, "a name with a part left over is taken");
        assert!(!next.exists() && !take_part(&next, 2).exists());

        for n in 2..=1_000 {
            std::fs::write(dir.join(format!("Audio Files/Vox_{n:02}.wav")), b"").unwrap();
        }
        let err = plan_takes(&e, &dir, 2).unwrap_err().to_string();
        assert!(err.contains("Vox"), "the error names the track: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A track whose name is longer than a file name can be on Linux records there, and its take can go on in more files.
    #[test]
    fn a_track_with_a_long_name_gets_take_files_that_can_be_made() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-long-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        armed(&mut e, &"か".repeat(100), "mono", "In 1");
        let first = plan_takes(&e, &dir, 2).unwrap()[0].2.clone();
        for file in [take_part(&first, 100), first] {
            write_take(&file, 10);
            assert!(file.file_name().unwrap().len() <= 255, "{file:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two armed tracks whose names sanitize alike get different take files in one plan.
    #[test]
    fn tracks_whose_names_sanitize_alike_get_their_own_take_files() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-alike-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        armed(&mut e, "Vox?", "mono", "In 1");
        armed(&mut e, "Vox!", "mono", "In 2");
        let plan = plan_takes(&e, &dir, 2).unwrap();
        assert_eq!(plan.len(), 2);
        assert_ne!(plan[0].2, plan[1].2, "{plan:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Names that differ only in case would clash on a volume that ignores case, whatever the
    /// system: two tracks "Vox" and "vox" get take files that differ in more than case.
    #[test]
    fn tracks_whose_names_differ_only_in_case_get_their_own_take_files() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-case-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        armed(&mut e, "Vox", "mono", "In 1");
        armed(&mut e, "vox", "mono", "In 2");
        let plan = plan_takes(&e, &dir, 2).unwrap();
        let names: Vec<String> = plan.iter().map(|(_, _, p)| p.file_name().unwrap().to_string_lossy().to_lowercase()).collect();
        assert_ne!(names[0], names[1], "{plan:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A source spelled another way (`sub/../`) still names the take file it uses, which stays.
    #[test]
    fn a_take_file_a_source_names_by_another_spelling_stays() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-alias-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let take = dir.join("Audio Files/Take.wav");
        write_take(&take, 1_000);
        std::fs::create_dir_all(dir.join("Audio Files/sub")).unwrap();
        let alias = dir.join("Audio Files/sub/../Take.wav");
        add_source(
            e.session_mut(),
            "Take",
            AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 100]] },
            Some(&alias.to_string_lossy()),
            FileFormat::Wav,
        );
        let plan = Recording {
            start: 1_000,
            pass: None,
            punch: Some(Range::new(5_000, 6_000)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track: vox, path: take.clone(), channels: 1 }],
        };
        assert!(finish_recording(&mut e, &plan, vec![(vox, take.clone())]).clips.is_empty());
        assert!(take.exists(), "the file the source names stays");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Takes of a track deleted while it recorded are placed nowhere, so they are removed too.
    #[test]
    fn the_takes_of_a_track_deleted_while_recording_are_removed() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-track-gone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let take = plan_takes(&e, &dir, 2).unwrap()[0].2.clone();
        write_take(&take, 1_000);
        let plan = Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track: vox, path: take.clone(), channels: 1 }],
        };
        e.execute("track.delete", &json!({"tracks": [vox.0]})).unwrap();
        assert!(finish_recording(&mut e, &plan, vec![(vox, take.clone())]).clips.is_empty());
        assert!(!take.exists(), "the take of the deleted track is removed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take file a source named before a step that dropped it stays: Undo brings the source back.
    #[test]
    fn a_take_file_an_undo_step_still_names_stays() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-undo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let take = plan_takes(&e, &dir, 2).unwrap()[0].2.clone();
        write_take(&take, 1_000);
        let linked = add_source(
            e.session_mut(),
            "Vox_01",
            AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 100]] },
            Some(&take.to_string_lossy()),
            FileFormat::Wav,
        );
        let before = std::sync::Arc::new(e.session().clone());
        e.session_mut().sources.retain(|src| src.id != linked);
        e.push_undo("Clear", before);
        let plan = Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track: vox, path: take.clone(), channels: 1 }],
        };
        e.execute("track.delete", &json!({"tracks": [vox.0]})).unwrap();
        assert!(finish_recording(&mut e, &plan, vec![(vox, take.clone())]).clips.is_empty());
        assert!(take.exists(), "the file a source in the undo history names stays");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take file the saved session names stays after the step that dropped its source has left
    /// the Undo history; a pre-roll take that nothing names is still removed.
    #[test]
    fn a_take_file_the_saved_session_names_stays() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-saved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let bass = armed(&mut e, "Bass", "mono", "In 2");
        let named = dir.join("Audio Files/Linked.wav");
        write_take(&named, 1_000);
        let linked = add_source(
            e.session_mut(),
            "Linked",
            AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 100]] },
            Some(&named.to_string_lossy()),
            FileFormat::Wav,
        );
        e.execute("session.save_as", &json!({"path": dir.join("Song.scraft").to_string_lossy()})).unwrap();
        // The file the saved session names for the source, wherever the save put it.
        let saved = e.session().sources.iter().find(|src| src.id == linked).map(|src| dir.join(&src.path)).unwrap();
        assert!(saved.exists());
        e.set_history_limit(1);
        let before = Arc::new(e.session().clone());
        e.session_mut().sources.retain(|src| src.id != linked);
        e.push_undo("Clear", before);
        let early = dir.join("Audio Files/Bass_01.wav");
        write_take(&early, 1_000);
        let plan = Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track: vox, path: saved.clone(), channels: 1 }, Take { track: bass, path: early.clone(), channels: 1 }],
        };
        // With one Undo level, deleting the tracks pushes the step that dropped the source out.
        e.execute("track.delete", &json!({"tracks": [vox.0, bass.0]})).unwrap();
        assert_eq!(e.undo_history().len(), 1);
        assert!(finish_recording(&mut e, &plan, vec![(vox, saved.clone()), (bass, early.clone())]).clips.is_empty());
        assert!(saved.exists(), "the file the saved session names stays");
        assert!(!early.exists(), "the take nothing names is removed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A source imported since the last save names its file relative to the working folder, not
    /// the session's: the take file it names stays.
    #[test]
    fn a_take_file_an_import_names_from_the_working_folder_stays() {
        let session = std::env::temp_dir().join(format!("soundcraft-take-cwd-session-{}", std::process::id()));
        let rel = PathBuf::from(format!("soundcraft-take-cwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&session);
        let _ = std::fs::remove_dir_all(&rel);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        e.execute("session.save_as", &json!({"path": session.join("Song.scraft").to_string_lossy()})).unwrap();
        let named = rel.join("Audio Files/Vox_01.wav");
        let take = std::env::current_dir().unwrap().join(&named);
        write_take(&take, 1_000);
        add_source(
            e.session_mut(),
            "Vox_01",
            AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 100]] },
            Some(&named.to_string_lossy()),
            FileFormat::Wav,
        );
        let plan = Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track: vox, path: take.clone(), channels: 1 }],
        };
        e.execute("track.delete", &json!({"tracks": [vox.0]})).unwrap();
        assert!(finish_recording(&mut e, &plan, vec![(vox, take.clone())]).clips.is_empty());
        let stayed = take.exists();
        let _ = std::fs::remove_dir_all(&session);
        let _ = std::fs::remove_dir_all(&rel);
        assert!(stayed, "the file the import names stays");
    }

    /// The clips on `vox`'s playlists, by playlist: (source file, start, length, offset in the file).
    fn passes(e: &Engine, vox: TrackId) -> Vec<Vec<(String, Samples, Samples, Samples)>> {
        let s = e.session();
        let file = |c: &Clip| s.sources.iter().find(|x| Some(x.id) == c.source()).map(|x| x.name.clone()).unwrap_or_default();
        let t = s.track(vox).unwrap();
        t.playlists.iter().map(|p| p.clips.iter().map(|c| (file(c), c.start, c.length, c.source_offset())).collect()).collect()
    }

    /// A take the recorder went on with in more files lands end to end, every frame in place; a
    /// punch keeps the part of each file inside it, and a file it keeps nothing of isn't added.
    #[test]
    fn a_take_in_several_files_lands_end_to_end() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = dir.join("Audio Files/Vox_01.wav");
        let files = [first.clone(), take_part(&first, 2), take_part(&first, 3)];
        assert_eq!(files[2], dir.join("Audio Files/Vox_01-3.wav"));
        for (f, frames) in files.iter().zip([1_000, 1_000, 500]) {
            write_take(f, frames);
        }
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let takes: Vec<_> = files.iter().map(|f| (vox, f.clone())).collect();
        assert_eq!(add_recording(&mut e, 1_000, takes.clone(), None).len(), 3);
        let all = |n: &str, start, len| (n.to_string(), start, len, 0);
        assert_eq!(passes(&e, vox), [vec![all("Vox_01", 1_000, 1_000), all("Vox_01-2", 2_000, 1_000), all("Vox_01-3", 3_000, 500)]]);
        e.execute("edit.undo", &json!({})).unwrap();

        let sources = e.session().sources.len();
        let plan = Recording {
            start: 1_000,
            pass: None,
            punch: Some(Range::new(1_800, 2_200)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: Vec::new(),
        };
        place_recording(&mut e, &plan, takes);
        assert_eq!(passes(&e, vox), [vec![("Vox_01".into(), 1_800, 200, 800), ("Vox_01-2".into(), 2_000, 200, 0)]]);
        assert_eq!(e.session().sources.len(), sources + 2, "the third file holds nothing inside the punch");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Each file of a take has the timecode its first sample was recorded at, so a clip moved away can
    /// go back: the stamp and the clip's place in the file give its position. This also holds after a
    /// pre-roll, where the file starts earlier than the clip, for the first pass of a loop, for an
    /// input at another rate than the session's, and for a take the placement or record offset moves.
    #[test]
    fn a_take_is_stamped_with_where_it_was_recorded() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-stamp-{}", std::process::id()));
        let selection = Some(Range::new(96_300, 97_300));
        for (rate, pass, punch, placement_offset, record_offset) in [
            (48_000, None, None, 0, 0),
            (48_000, None, selection, 0, 0),
            (48_000, Some(1_000), selection, 0, 0),
            (44_100, None, None, 0, 0),
            (48_000, None, None, 142, 0),
            (48_000, None, None, -142, 0),
            (48_000, None, selection, 142, 30),
            (48_000, Some(1_000), selection, 142, -30),
        ] {
            let _ = std::fs::remove_dir_all(&dir);
            let first = dir.join("Audio Files/Vox_01.wav");
            let files = [first.clone(), take_part(&first, 2)];
            std::fs::create_dir_all(dir.join("Audio Files")).unwrap();
            for f in &files {
                std::fs::write(f, [craft_audio::wav_float_header(rate, 1, 800).unwrap(), vec![0; 3_200]].concat()).unwrap();
            }
            let mut e = Engine::default();
            let vox = armed(&mut e, "Vox", "mono", "In 1");
            e.execute("setup.current_timecode", &json!({"timecode": "01:00:00:00"})).unwrap();
            let plan = Recording { start: 96_000, pass, punch, placement_offset, record_offset, rate, takes: Vec::new() };
            place_recording(&mut e, &plan, files.iter().map(|f| (vox, f.clone())).collect());
            let s = e.session();
            assert_eq!(s.format_position(0, soundcraft_time::TimeFormat::Timecode), "01:00:00:00");
            let clips = &s.track(vox).unwrap().playlists[0].clips;
            assert_eq!(clips.len(), 2, "one from each file");
            for c in clips {
                let stamp = s.source(c.source().unwrap()).unwrap().time_reference;
                assert_eq!(stamp as i64 - s.timecode_start + c.source_offset(), c.start, "{} at {rate} Hz, {pass:?}, {punch:?}", c.name);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Loop recording: the passes run on across the take's files, a pass that spans two files
    /// becomes two clips butted on its playlist.
    #[test]
    fn loop_passes_run_on_across_a_takes_files() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-take-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = dir.join("Audio Files/Vox_01.wav");
        let files = [first.clone(), take_part(&first, 2), take_part(&first, 3)];
        for (f, frames) in files.iter().zip([1_000, 1_000, 500]) {
            write_take(f, frames);
        }
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        add_recording(&mut e, 1_000, files.iter().map(|f| (vox, f.clone())).collect(), Some(800));
        let clip = |n: &str, start, len, at| (n.to_string(), start, len, at);
        assert_eq!(
            passes(&e, vox),
            [
                vec![clip("Vox_01", 1_000, 800, 0)],
                vec![clip("Vox_01", 1_000, 200, 800), clip("Vox_01-2", 1_200, 600, 0)],
                vec![clip("Vox_01-2", 1_000, 400, 600), clip("Vox_01-3", 1_400, 400, 0)],
            ]
        );
        // The last 100 of an 800-sample pass are not past its midpoint: no fourth pass is placed,
        // and the take's last file still holds them.
        assert_eq!(e.session().sources.len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A mono take file of `frames` samples that all hold `value`, so a test can tell which file a
    /// clip plays.
    fn write_take_of(path: &Path, frames: usize, value: f32) {
        let mut bytes = craft_audio::wav_float_header(48_000, 1, frames as u64).unwrap();
        bytes.extend((0..frames).flat_map(|_| value.to_le_bytes()));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// The value the first sample of each clip on `vox`'s playlists plays, pass by pass.
    fn heard(e: &Engine, vox: TrackId) -> Vec<Vec<f32>> {
        let s = e.session();
        let t = s.track(vox).unwrap();
        let first = |c: &Clip| {
            let audio = c.source().and_then(|id| s.pool.get(id)).unwrap();
            audio.buffer.channels[0][usize::try_from(c.source_offset()).unwrap()]
        };
        t.playlists.iter().map(|p| p.clips.iter().map(first).collect()).collect()
    }

    /// Each clip plays the file it was cut from, at the right place in it, with or without a
    /// punch: three files of different lengths and contents in order.
    #[test]
    fn each_clip_of_a_take_plays_its_own_file() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-audio-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = dir.join("Audio Files/Vox_01.wav");
        let files = [first.clone(), take_part(&first, 2), take_part(&first, 3)];
        for (f, (frames, v)) in files.iter().zip([(1_000, 0.1), (700, 0.2), (400, 0.3)]) {
            write_take_of(f, frames, v);
        }
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let takes: Vec<_> = files.iter().map(|f| (vox, f.clone())).collect();
        add_recording(&mut e, 0, takes.clone(), None);
        assert_eq!(heard(&e, vox), [vec![0.1, 0.2, 0.3]]);
        assert_eq!(passes(&e, vox)[0].iter().map(|c| (c.1, c.2)).collect::<Vec<_>>(), [(0, 1_000), (1_000, 700), (1_700, 400)]);
        e.execute("edit.undo", &json!({})).unwrap();
        // a punch over the second and third files: only they are read and placed
        let sources = e.session().sources.len();
        let plan = Recording {
            start: 0,
            pass: None,
            punch: Some(Range::new(1_500, 1_900)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: Vec::new(),
        };
        place_recording(&mut e, &plan, takes);
        assert_eq!(heard(&e, vox), [vec![0.2, 0.3]]);
        assert_eq!(passes(&e, vox), [vec![("Vox_01-2".into(), 1_500, 200, 500), ("Vox_01-3".into(), 1_700, 200, 0)]]);
        assert_eq!(e.session().sources.len(), sources + 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The take ends at a file that can't be read: the files after it are not placed, since where
    /// they go depends on its length. So with a punch, where only the files' lengths are read first.
    #[test]
    fn a_take_ends_at_a_file_that_cant_be_read() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-unreadable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = dir.join("Audio Files/Vox_01.wav");
        let files = [first.clone(), take_part(&first, 2), take_part(&first, 3)];
        write_take_of(&files[0], 1_000, 0.1);
        std::fs::write(&files[1], b"not a wave file").unwrap();
        write_take_of(&files[2], 500, 0.3);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let takes: Vec<_> = files.iter().map(|f| (vox, f.clone())).collect();
        add_recording(&mut e, 0, takes.clone(), None);
        assert_eq!(heard(&e, vox), [vec![0.1]]);
        e.execute("edit.undo", &json!({})).unwrap();
        let plan = Recording {
            start: 0,
            pass: None,
            punch: Some(Range::new(500, 5_000)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: Vec::new(),
        };
        place_recording(&mut e, &plan, takes);
        assert_eq!(passes(&e, vox), [vec![("Vox_01".into(), 500, 500, 500)]]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A loop pass longer than a file runs on across three of them: three clips butted on one
    /// playlist.
    #[test]
    fn a_pass_runs_on_across_three_files() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-three-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = dir.join("Audio Files/Vox_01.wav");
        let files = [first.clone(), take_part(&first, 2), take_part(&first, 3), take_part(&first, 4)];
        for (f, v) in files.iter().zip([0.1, 0.2, 0.3, 0.4]) {
            write_take_of(f, 300, v);
        }
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        add_recording(&mut e, 0, files.iter().map(|f| (vox, f.clone())).collect(), Some(800));
        let clip = |n: &str, start, len, at| (n.to_string(), start, len, at);
        assert_eq!(passes(&e, vox)[0], [clip("Vox_01", 0, 300, 0), clip("Vox_01-2", 300, 300, 0), clip("Vox_01-3", 600, 200, 0)]);
        assert_eq!(heard(&e, vox)[0], [0.1, 0.2, 0.3]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With a punch, a file is decoded only if the punch keeps some of it: one outside it is never
    /// read (here it no longer exists, and nothing is reported). One inside it that can't be decoded
    /// ends the take there, as an unreadable file does, and says why.
    #[test]
    fn a_punch_decodes_only_the_files_it_keeps() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-lazy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = dir.join("Audio Files/Vox_01.wav");
        let files = [first.clone(), take_part(&first, 2), take_part(&first, 3)];
        for (f, v) in files.iter().zip([0.1, 0.2, 0.3]) {
            write_take_of(f, 300, v);
        }
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let measured = |f: &PathBuf| measure_take_file(f, 48_000).unwrap();
        let mut take: Vec<_> = files.iter().map(measured).collect();
        std::fs::remove_file(&files[2]).unwrap();
        let (clips, _, problems) = place_take(e.session_mut(), vox, std::mem::take(&mut take), 0, 0, None, Some(Range::new(100, 500)), true);
        assert_eq!((clips.len(), problems), (2, Vec::new()), "the third file is outside the punch: never read");
        assert_eq!(heard(&e, vox), [vec![0.1, 0.2]]);

        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        write_take_of(&files[2], 300, 0.3);
        let take: Vec<_> = files.iter().map(measured).collect();
        std::fs::remove_file(&files[1]).unwrap();
        let (clips, _, problems) = place_take(e.session_mut(), vox, take, 0, 0, None, Some(Range::new(100, 800)), true);
        assert_eq!(clips.len(), 1, "the take ends at the file that can't be decoded");
        assert!(problems.len() == 1 && problems[0].0 == files[1] && problems[0].1.contains("Vox_01-2.wav"), "{problems:?}");
        assert_eq!(heard(&e, vox), [vec![0.1]]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The source of the last take placed, and whether it plays from its file.
    fn last_take(e: &Engine) -> (soundcraft_model::Source, bool) {
        let src = e.session().sources.last().unwrap().clone();
        let streamed = soundcraft_mix::streamed(e.session().pool.get(src.id).unwrap()).is_some();
        (src, streamed)
    }

    /// A take long enough to stream plays from its file once placed, whole or punched, and sounds
    /// as the same take decoded into memory; a shorter one is decoded, as before.
    #[test]
    fn a_long_take_plays_from_its_file_and_sounds_as_decoded() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-stream-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Audio Files/Vox_01.wav");
        write_take(&path, 20_000);
        let range = Range::new(0, 25_000);
        let mut decoded = Engine::default();
        let vox = armed(&mut decoded, "Vox", "mono", "In 1");
        add_recording(&mut decoded, 1_000, vec![(vox, path.clone())], None);
        let (src, streamed) = last_take(&decoded);
        assert!(!streamed && !src.unsaved, "below the threshold a take is decoded");

        let _threshold = super::super::session::StreamThreshold::set(1 << 12);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        add_recording(&mut e, 1_000, vec![(vox, path.clone())], None);
        let (src, streamed) = last_take(&e);
        assert!(streamed, "a long take plays from its file");
        assert!(!src.unsaved && src.frames == 20_000, "{src:?}");
        let heard = soundcraft_mix::render_range(e.session(), range, 1_024);
        assert!(heard[0].iter().any(|v| v.abs() > 0.1), "the take sounds");
        assert_eq!(heard, soundcraft_mix::render_range(decoded.session(), range, 1_024));

        e.execute("edit.undo", &json!({})).unwrap();
        let plan = Recording {
            start: 1_000,
            pass: None,
            punch: Some(Range::new(5_000, 9_000)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: Vec::new(),
        };
        place_recording(&mut e, &plan, vec![(vox, path.clone())]);
        assert!(last_take(&e).1, "a punched take plays from its file too");
        assert_eq!(passes(&e, vox), [vec![("Vox_01".into(), 5_000, 4_000, 4_000)]]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take's overview summed up while it was recorded is used when it is placed, and let go of
    /// when the file is too short to play from disk.
    #[test]
    fn a_placed_take_uses_the_overview_made_while_it_was_recorded() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-recorded-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = ["Vox_01.wav", "Vox_01-2.wav"].map(|name| dir.join("Audio Files").join(name));
        for (path, frames) in paths.iter().zip([20_000, 1_000]) {
            write_take(path, frames);
            let samples = craft_audio::decode(&std::fs::read(path).unwrap(), None).unwrap().1.channels.remove(0);
            soundcraft_mix::RecordedOverview::new(1).unwrap().push(&samples).unwrap().keep(path, 48_000);
        }
        let _threshold = super::super::session::StreamThreshold::set(1 << 12);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let placed = add_recording(&mut e, 1_000, paths.iter().map(|path| (vox, path.clone())).collect(), None);
        assert_eq!(placed.len(), 2);
        let used = |name: &str| {
            let src = e.session().sources.iter().find(|src| src.name == name).unwrap();
            soundcraft_mix::streamed(e.session().pool.get(src.id).unwrap()).map(|take| take.overview_loaded())
        };
        assert_eq!((used("Vox_01"), used("Vox_01-2")), (Some(true), None), "placing the long file read it again");
        let short = soundcraft_mix::open_streamed(&paths[1], 48_000, 1).unwrap().unwrap();
        assert!(!soundcraft_mix::streamed(&short).unwrap().overview_loaded(), "the short file's overview is still kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A long take moved by its placement offset (the device timing and the delay compensation)
    /// plays from its file where the offset puts it: captured early, it is cut at the record start
    /// (its file is read once laid out); captured late, it is placed whole, later.
    #[test]
    fn a_long_take_moved_by_its_placement_offset_plays_from_its_file() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-stream-moved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Audio Files/Vox_01.wav");
        write_take(&path, 20_000);
        let _threshold = super::super::session::StreamThreshold::set(1 << 12);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        for (offset, placed) in [(693, ("Vox_01".to_string(), 1_000, 19_307, 693)), (-300, ("Vox_01".to_string(), 1_300, 20_000, 0))] {
            let plan =
                Recording { start: 1_000, pass: None, punch: None, placement_offset: offset, record_offset: 0, rate: 48_000, takes: Vec::new() };
            place_recording(&mut e, &plan, vec![(vox, path.clone())]);
            assert!(last_take(&e).1, "offset {offset}: the moved take plays from its file");
            assert_eq!(passes(&e, vox), [vec![placed]], "offset {offset}");
            e.execute("edit.undo", &json!({})).unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Without device timing (WASAPI reports no output latency) a take is still moved by the
    /// main mix's delay compensation. Two 71-sample inserts on the playing track: with
    /// compensation on the mix delays what is heard by 142 samples, the input hears the pulse
    /// played at 5_000 at take sample 4_142, and the placement offset of 142 puts it back at
    /// 5_000; with compensation off nothing is compensated (offset 0) and the uncompensated
    /// inserts leave it 142 late. The take streams from its file either way.
    #[test]
    fn a_take_without_device_timing_is_moved_by_the_delay_compensation() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-untimed-pdc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Audio Files/Vox_01.wav");
        let (frames, heard_at) = (20_000usize, 4_142usize);
        let mut bytes = craft_audio::wav_float_header(48_000, 1, frames as u64).unwrap();
        bytes.extend((0..frames).flat_map(|i| if i == heard_at { 0.5f32 } else { 0.0 }.to_le_bytes()));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        let _threshold = super::super::session::StreamThreshold::set(1 << 12);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        // (compensation on: the 142 samples the stamp included; off: none) -> where the pulse lands
        for (offset, pulse) in [(142, 5_000), (0, 5_142)] {
            let plan =
                Recording { start: 1_000, pass: None, punch: None, placement_offset: offset, record_offset: 0, rate: 48_000, takes: Vec::new() };
            place_recording(&mut e, &plan, vec![(vox, path.clone())]);
            assert!(last_take(&e).1, "offset {offset}: the take plays from its file");
            let (_, start, _, source_offset) = passes(&e, vox)[0][0].clone();
            assert_eq!(start + (heard_at as Samples - source_offset), pulse, "offset {offset}");
            e.execute("edit.undo", &json!({})).unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take placed while the transport runs on (a punch-out) is decoded into memory, however
    /// long, so no stream is opened under the audio thread; the same take placed once stopped
    /// streams.
    #[test]
    fn a_take_placed_while_playing_is_decoded() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-playing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Audio Files/Vox_01.wav");
        write_take(&path, 20_000);
        let _threshold = super::super::session::StreamThreshold::set(1 << 12);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        e.transport.playing = true;
        let plan = Recording {
            start: 0,
            pass: None,
            punch: Some(Range::new(5_000, 9_000)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: Vec::new(),
        };
        place_recording(&mut e, &plan, vec![(vox, path.clone())]);
        let (src, streamed) = last_take(&e);
        assert!(!streamed && !src.unsaved && src.frames == 20_000, "{src:?}");
        e.execute("edit.undo", &json!({})).unwrap();
        e.transport.playing = false;
        place_recording(&mut e, &plan, vec![(vox, path)]);
        assert!(last_take(&e).1, "once stopped the take streams");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A streamed take survives a save where it is (its file is not written again) and a save
    /// to another folder: both open again to the same audio.
    #[test]
    fn a_streamed_take_opens_again_after_a_save() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-reopen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _threshold = super::super::session::StreamThreshold::set(1 << 12);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let session = dir.join("Song/Song.scraft").to_string_lossy().into_owned();
        e.execute("session.save_as", &json!({"path": session})).unwrap();
        let path = dir.join("Song/Audio Files/Vox_01.wav");
        write_take(&path, 20_000);
        add_recording(&mut e, 1_000, vec![(vox, path)], None);
        assert!(last_take(&e).1);
        let range = Range::new(0, 25_000);
        let heard = soundcraft_mix::render_range(e.session(), range, 1_024);
        assert_eq!(save_session(&mut e, &session).unwrap(), 0, "the take is saved where it was recorded");
        let copy = dir.join("Copy/Song.scraft").to_string_lossy().into_owned();
        super::super::session::save_session_copy(&mut e, &copy).unwrap();
        for saved in [&session, &copy] {
            let mut back = Engine::default();
            assert_eq!(super::super::session::open_session(&mut back, saved).unwrap(), Vec::<String>::new());
            let (src, streamed) = last_take(&back);
            assert!(streamed && src.frames == 20_000, "{saved}: {src:?}");
            assert_eq!(soundcraft_mix::render_range(back.session(), range, 1_024), heard, "{saved}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take recorded at another rate than the session's is converted into memory, however long.
    #[test]
    fn a_take_at_another_rate_is_still_converted() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-rate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Audio Files/Vox_01.wav");
        let frames = 20_000;
        let mut bytes = craft_audio::wav_float_header(44_100, 1, frames).unwrap();
        bytes.extend((0..frames).flat_map(|i| (i as f32 / frames as f32 - 0.5).to_le_bytes()));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        let _threshold = super::super::session::StreamThreshold::set(1 << 12);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        add_recording(&mut e, 0, vec![(vox, path)], None);
        let (src, streamed) = last_take(&e);
        assert!(!streamed && src.unsaved, "{src:?}");
        assert!(src.frames > frames, "converted up to the session's rate: {}", src.frames);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take file holds what can be placed and opened again: the import limit at the session's
    /// rate, and at another rate also no more than a conversion keeps per channel.
    #[test]
    fn a_take_file_holds_what_the_session_can_read_back() {
        let (import, converted) = (MAX_IMPORT_SAMPLES as u64, soundcraft_dsp::offline::MAX_OFFLINE_SAMPLES as u64);
        assert_eq!(take_file_samples(48_000, 48_000), import);
        assert_eq!(take_file_samples(96_000, 48_000), converted * 2);
        assert_eq!(take_file_samples(44_100, 48_000), converted * 44_100 / 48_000);
        assert_eq!(take_file_samples(192_000, 8_000), import);
        assert_eq!(take_part(Path::new("/s/Audio Files/Gtr_12.wav"), 2), Path::new("/s/Audio Files/Gtr_12-2.wav"));
    }

    #[test]
    fn a_take_shows_the_pass_under_way_within_the_punch_while_it_records() {
        assert_eq!(live_span(1_000, None, None, 0), None);
        assert_eq!(live_span(1_000, None, None, 500), Some((1_000, Range::new(1_000, 1_500))));
        assert_eq!(live_span(1_000, Some(400), None, 900), Some((200, Range::new(1_000, 1_100))));
        assert_eq!(live_span(1_000, Some(400), None, 800), None);
        let punch = Some(Range::new(1_200, 1_400));
        assert_eq!(live_span(1_000, None, punch, 150), None);
        assert_eq!(live_span(1_000, None, punch, 500), Some((1_000, Range::new(1_200, 1_400))));
    }

    #[test]
    fn a_loop_take_stopped_before_the_middle_of_its_first_pass_is_discarded() {
        // Stopped before the middle of the first pass: the take is discarded, so nothing goes on
        // the track or into the Clip List, and there is nothing to undo. Once the recording is
        // finished, its file is removed, as a pass stopped in the pre-roll leaves none.
        let dir = std::env::temp_dir().join(format!("soundcraft-short-loop-{}", std::process::id()));
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let undo_before = e.undo_label().map(str::to_string);
        let take = dir.join("Audio Files/Short Loop.wav");
        write_take(&take, 499);
        let plan = Recording {
            start: 700,
            pass: Some(400),
            punch: Some(Range::new(1_000, 1_400)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![],
        };
        assert!(place_recording(&mut e, &plan, vec![(vox, take.clone())]).clips.is_empty());
        assert!(e.session().sources.is_empty(), "the take is not in the Clips list");
        assert_eq!(e.undo_label().map(str::to_string), undo_before, "nothing to undo");
        assert!(take.exists(), "placing alone leaves the file");
        assert!(finish_recording(&mut e, &plan, vec![(vox, take.clone())]).clips.is_empty());
        assert!(!take.exists(), "the discarded take's file is removed");
        // A kept loop take keeps its file.
        let kept = dir.join("Audio Files/Long Loop.wav");
        write_take(&kept, 800);
        assert_eq!(finish_recording(&mut e, &plan, vec![(vox, kept.clone())]).clips.len(), 1);
        assert!(kept.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_loop_take_whose_file_cannot_be_read_reports_it_beside_no_clips() {
        // Past the middle of the first pass, but the take's file is missing: placement says the
        // file failed, so the caller does not report an early stop.
        let dir = std::env::temp_dir().join(format!("soundcraft-unreadable-loop-{}", std::process::id()));
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let undo_before = e.undo_label().map(str::to_string);
        let plan = Recording {
            start: 700,
            pass: Some(400),
            punch: Some(Range::new(1_000, 1_400)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![],
        };
        let placed = place_recording(&mut e, &plan, vec![(vox, dir.join("Audio Files/Gone.wav"))]);
        assert!(placed.clips.is_empty());
        assert_eq!(placed.load_errors.len(), 1, "{placed:?}");
        assert!(placed.load_errors[0].contains("Gone.wav"), "{placed:?}");
        assert_eq!(e.undo_label().map(str::to_string), undo_before, "nothing to undo");
        // A take that was read and stopped early has no load error.
        let take = dir.join("Audio Files/Short Loop.wav");
        write_take(&take, 499);
        let placed = place_recording(&mut e, &plan, vec![(vox, take)]);
        assert_eq!(placed, PlacedRecording::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loop_passes_start_after_preroll_and_keep_only_a_majority_tail() {
        let selection = Some(Range::new(1_000, 1_400));
        let clips = |len| kept_spans(700, 0, len, Some(400), selection);
        assert!(clips(499).is_empty(), "an early stop on the first pass places no clip");
        assert!(clips(500).is_empty(), "at the midpoint no majority was recorded");
        assert_eq!(clips(501), vec![(0, Range::new(300, 501), 1_000)]);
        let full = vec![(0, Range::new(300, 700), 1_000), (1, Range::new(700, 1_100), 1_000), (2, Range::new(1_100, 1_500), 1_000)];
        assert_eq!(clips(1_700), full);
        let mut with_tail = full;
        with_tail.push((3, Range::new(1_500, 1_701), 1_000));
        assert_eq!(clips(1_701), with_tail);
        assert_eq!(live_span(700, Some(400), selection, 200), None);
        assert_eq!(live_span(700, Some(400), selection, 310), Some((700, Range::new(1_000, 1_010))));
        assert_eq!(live_span(700, Some(400), selection, 700), None);
        assert_eq!(live_span(700, Some(400), selection, 730), Some((300, Range::new(1_000, 1_030))));
    }
}
