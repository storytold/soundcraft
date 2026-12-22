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
/// takes start on the timeline, the loop length they split into when loop recording, and the
/// punch range they're trimmed to.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Recording {
    pub start: Samples,
    pub pass: Option<Samples>,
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
    /// Session samples this take is placed later by, on top of the plan's placement offset: the
    /// offset set for the hardware input it records from, for an input whose delay differs from
    /// the one the driver reports for every input (a digital input has no converter delay).
    /// Negative places it earlier. Older plans have none.
    #[serde(default)]
    pub input_offset: Samples,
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

/// Place recorded take files as `plan` says, as one undo step ("Record").
pub fn place_recording(e: &mut Engine, plan: &Recording, takes: Vec<(TrackId, PathBuf)>) -> Vec<soundcraft_model::ClipId> {
    add_recording_in(e, plan.start, Shift::of(plan, &input_offsets(plan)), takes, plan.pass, plan.punch, &[]).clips
}

/// Each take's input offset in `plan`, by track; a track with none (or with only a zero one) is
/// placed by the plan's placement offset alone.
fn input_offsets(plan: &Recording) -> Vec<(TrackId, Samples)> {
    plan.takes.iter().filter(|t| t.input_offset != 0).map(|t| (t.track, t.input_offset)).collect()
}

/// What [`finish_recording`] placed.
#[derive(Debug, Default)]
pub struct Finished {
    pub clips: Vec<soundcraft_model::ClipId>,
    /// The first file of each take that held audio and would have kept some without the record
    /// offset and its input's offset, but kept none with them: the offsets moved it before the
    /// record start, outside the punch range, or past the loop passes. Nothing was placed from it,
    /// and its files stay on disk: an offset may have been set wrong, and Undo can't bring back a
    /// deleted take.
    pub kept_for_offset: Vec<PathBuf>,
}

/// A take file that couldn't be read as its take was placed, which ended that take there.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Unread {
    /// The take was recorded into a Media Folder.
    pub managed: bool,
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
    let placed = add_recording_in(e, plan.start, Shift::of(plan, &input_offsets(plan)), takes, plan.pass, plan.punch, placed);
    (placed.clips, placed.unread)
}

/// [`place_recording`] at the end of a pass, which then deletes the files of each take nothing was
/// placed from: a pass stopped in the pre-roll, before the punch range, leaves no file behind. A
/// take with a placed clip keeps all its files, even those that hold only pre-roll: until the
/// finished session is saved, recovering an interrupted session finds the take from its first
/// file on. A take that keeps nothing only because of the record offset keeps its files
/// ([`Finished::kept_for_offset`]). A take with a file that couldn't be read (that is reported) is
/// kept, and so is a file a source names, in the session, in a document Undo or Redo can bring
/// back, or in the session as last saved.
pub fn finish_recording(e: &mut Engine, plan: &Recording, takes: Vec<(TrackId, PathBuf)>) -> Finished {
    finish_recording_keeping(e, plan, takes).0
}

/// [`finish_recording`], also returning the part of `plan` recovery still has to place: the takes
/// recorded into a Media Folder that ended at a file Stop couldn't read (its drive went away, say),
/// with the plan's start, loop and punch. `None` when there are none. A take nothing was placed
/// from because the pre-roll, a punch or a loop keeps none of it isn't one of them, nor is one
/// whose placed files recovery couldn't tell from the rest (one kept in memory, or a loop pass).
pub fn finish_recording_keeping(e: &mut Engine, plan: &Recording, takes: Vec<(TrackId, PathBuf)>) -> (Finished, Option<Recording>) {
    let Placed { clips, unused, kept_for_offset, retry, .. } =
        add_recording_in(e, plan.start, Shift::of(plan, &input_offsets(plan)), takes, plan.pass, plan.punch, &[]);
    let finished = Finished { clips, kept_for_offset };
    let kept: Vec<Take> = plan.takes.iter().filter(|t| retry.contains(&t.track)).cloned().collect();
    let kept = (!kept.is_empty()).then(|| Recording { takes: kept, ..plan.clone() });
    if unused.is_empty() {
        return (finished, kept);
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
    for path in unused {
        if !used.contains(&super::resolved(&path))
            && let Err(err) = super::remove_file(&path)
        {
            log::warn!("recording: couldn't remove the unused take: {err}");
        }
    }
    (finished, kept)
}

/// Turn recorded take files into clips at `start`, as one undo step ("Record"); each file is the
/// source of its clips. `takes` are grouped by track; a track's files, in the order given (the
/// recorder's order: first file, then [`take_part`] 2, 3, …), are one take that went on in a new
/// file when one was full, and its clips are cut where one file ends and the next begins. A file
/// that can't be read ends its take there: where the files after it go depends on its length. With
/// `pass` (loop recording), a take becomes one clip per pass (at most 1000), each pass after the
/// first on a new playlist.
pub fn add_recording(e: &mut Engine, start: Samples, takes: Vec<(TrackId, PathBuf)>, pass: Option<Samples>) -> Vec<soundcraft_model::ClipId> {
    add_recording_in(e, start, Shift { all: 0, record_offset: 0, inputs: &[] }, takes, pass, None, &[]).clips
}

/// How far [`add_recording_in`] moves the takes of a pass from where they were recorded: `all`
/// samples earlier for every take (the placement offset), and a track listed in `inputs` that many
/// samples later on top (earlier when negative).
#[derive(Clone, Copy)]
struct Shift<'a> {
    all: Samples,
    /// The record offset `all` includes ([`Recording::record_offset`]).
    record_offset: Samples,
    inputs: &'a [(TrackId, Samples)],
}

impl<'a> Shift<'a> {
    fn of(plan: &Recording, inputs: &'a [(TrackId, Samples)]) -> Self {
        Shift { all: plan.placement_offset, record_offset: plan.record_offset, inputs }
    }
}

/// What [`add_recording_in`] placed and left.
struct Placed {
    clips: Vec<soundcraft_model::ClipId>,
    /// The files of the takes nothing was placed from because the pre-roll, a punch or a loop kept
    /// none of them, whose files could all be read, and that would have kept none without the
    /// record offset and their input's offset either.
    unused: Vec<PathBuf>,
    /// The first file of each take kept on disk because only the record offset and its input's
    /// offset made it keep nothing (see [`Finished::kept_for_offset`]).
    kept_for_offset: Vec<PathBuf>,
    /// The files that couldn't be read, each of which ended its take.
    unread: Vec<Unread>,
    /// The tracks whose take, recorded into a Media Folder, ended at a file that couldn't be read,
    /// and that recovery can place the rest of from the plan: each file placed from it plays from
    /// the Media Folder, where recovery finds it in the session, and no loop pass was placed.
    retry: Vec<TrackId>,
}

/// [`add_recording`] limited to the `punch` range: each clip is cut to it before it's placed, so
/// the material around the punch isn't overwritten. Also tells which takes nothing was placed
/// from, and which files couldn't be read ([`Placed`]). The files in `placed` are already in the
/// session ([`place_recording_reporting`]). Each take is moved by `shift` ([`Shift`]).
fn add_recording_in(
    e: &mut Engine,
    start: Samples,
    shift: Shift,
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
    let mut out = Vec::new();
    let mut unused = Vec::new();
    let mut kept_for_offset = Vec::new();
    let mut unread = Vec::new();
    let mut retry = Vec::new();
    for (tid, paths) in tracks {
        let later = shift.inputs.iter().find(|(t, _)| *t == tid).map_or(0, |(_, n)| *n);
        // Both offsets the user set for this take: the record offset and its input's.
        let user_offset = shift.record_offset.saturating_add(later);
        let shift = shift.all.saturating_sub(later);
        let every_file_placed = pass.is_none() && punch.is_none() && shift <= 0;
        let mut files = Vec::new();
        let count = paths.len();
        let managed = paths.iter().any(|p| take_file(p).1);
        let mut problems = Vec::new();
        // Every file read plays from its Media Folder.
        let mut linked = true;
        for path in paths {
            // Where the take recorded at `path` is now: its file's published name once it has one.
            let (file, in_media) = take_file(&path);
            if placed.contains(&path) {
                // Already in the session: only its length is needed, for where the next file goes.
                match measure_take_file(&file, hz) {
                    Ok(file) => files.push(TakeFile { placed: true, ..file }),
                    Err(err) => {
                        problems.push(err.to_string());
                        break;
                    }
                }
                continue;
            }
            // A take that can't be named in its Media Folder is kept like any unsaved audio, read
            // from where it is.
            let link = publish_take(&path).unwrap_or_else(|err| {
                e.message(format!("{}: save the session to keep this recording, which couldn't be finished there ({err})", path.display()));
                None
            });
            let in_place = link.is_some() || !in_media;
            let name = take_name(&path);
            // Without a link, the file as it is now: a capture recovery finds already published
            // is under its published name, not the capture's.
            let path = link.as_ref().map_or_else(|| take_file(&path).0, |l| PathBuf::from(&l.path));
            let read = if every_file_placed { read_take_file(&path, hz, stream && in_place) } else { measure_take_file(&path, hz) };
            // Where the files after an unreadable one go depends on its length: the take ends there.
            match read {
                Ok(file) => {
                    linked &= link.is_some();
                    files.push(TakeFile { name, link, unsaved: file.unsaved || !in_place, ..file });
                }
                Err(err) => {
                    problems.push(err.to_string());
                    break;
                }
            }
        }
        let all_read = files.len() == count;
        // What the take would keep with the record offset and its input's offset taken out: a
        // take that keeps nothing but would have kept audio without them was moved out by the
        // offsets, not stopped in the pre-roll or before the punch, and keeps its files.
        let held = files.iter().fold(0, |n: Samples, f| n.saturating_add(f.len));
        let first = files.first().map(|f| f.path.clone());
        // A pass stopped in the pre-roll arrives with its punch range cut to nothing at the
        // punch-in, so neither way keeps the audio a negative offset's tail took in after it.
        let unshifted = shift.saturating_add(user_offset);
        let kept_without_offset = user_offset != 0 && held > 0 && !kept_spans(start, unshifted, held, pass, punch).is_empty();
        let kept_without_offset = kept_without_offset && all_read && e.session().track(tid).is_some();
        let (clips, skipped, placing) = place_take(e.session_mut(), tid, files, start, shift, pass, punch, stream);
        let failed = !problems.is_empty() || !placing.is_empty();
        if managed && failed && linked && (pass.is_none() || clips.is_empty()) {
            retry.push(tid);
        }
        for problem in problems.into_iter().chain(placing) {
            e.message(problem.clone());
            unread.push(Unread { managed, error: problem });
        }
        // A take the offset alone threw away keeps its files: only a pre-roll, punch or loop
        // that keeps none of a take makes them unused.
        let thrown_away = kept_without_offset && clips.is_empty();
        if thrown_away {
            kept_for_offset.extend(first);
        }
        out.extend(clips);
        if all_read && !thrown_away {
            unused.extend(skipped);
        }
    }
    if !out.is_empty() {
        e.push_undo("Record", before);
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
        && let Ok(Some(audio)) = super::session::stream_file(path, hz)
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

/// The read failure a test injects into placing the take file at `path` ([`FAIL_TAKE_READS`]).
#[cfg(test)]
fn injected_read_failure(path: &Path) -> Result<(), EngineError> {
    if FAIL_TAKE_READS.get() {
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
/// as an unreadable file does, and what went wrong is returned beside the clips, after the take's
/// files when nothing at all was placed from it.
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
) -> (Vec<soundcraft_model::ClipId>, Vec<PathBuf>, Vec<String>) {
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
    // Work out what each pass keeps first, so a file nothing is placed from isn't read or registered:
    // (pass index, the span of the take it keeps, where that span starts on the timeline).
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
                problems.push(err.to_string());
                break;
            }
        };
        // (its clips stay within what it holds, should the header have said more)
        let frames = i64::try_from(soundcraft_mix::source_frames(&audio)).unwrap_or(0);
        let span = Range::new(span.start, span.start.saturating_add(frames.min(span.len())));
        let name = file.name;
        let src = add_source_audio(s, &name, audio, Some(&file.path.to_string_lossy()), FileFormat::Wav);
        if let Some(x) = s.sources.last_mut() {
            x.unsaved = file.unsaved;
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
            t.playlists.push(soundcraft_model::Playlist::new(format!("{}.{:02}", t.name, t.playlists.len() + 1)));
            t.active_playlist = t.playlists.len() - 1;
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
/// Without `pass` the take is one span, cut to `punch`, or to `start` onwards when it began early.
/// With `pass` (loop recording) pass `i` is the take from `shift + i × pass` on, each starting at
/// `start` (the first one later by as much as capture began late) and cut to `punch`; at most 1000
/// passes from the first one capture reached (rounds wholly before the take's first sample are
/// skipped, not counted), and a last pass shorter than an eighth of `pass` is dropped. A pass that
/// keeps nothing (capture had not reached it, or it is outside the punch) is left out.
fn kept_spans(start: Samples, shift: Samples, len: Samples, pass: Option<Samples>, punch: Option<Range>) -> Vec<(usize, Range, Samples)> {
    let mut kept = Vec::new();
    let Some(pass) = pass.filter(|p| *p > 0) else {
        let origin = start.saturating_sub(shift);
        let take = Range::new(origin, origin.saturating_add(len));
        let crop = punch.or_else(|| (shift > 0).then(|| Range::new(start, Samples::MAX)));
        if let Some(on) = crop.map_or(Some(take), |c| take.intersect(&c)).filter(|r| !r.is_empty()) {
            kept.push((0, Range::new(on.start - origin, on.end - origin), on.start));
        }
        return kept;
    };
    // The first round capture reached: rounds that ended before the take's first sample hold
    // nothing and do not count toward the limit.
    let skip = usize::try_from(shift.saturating_neg().max(0) / pass).unwrap_or(usize::MAX);
    for index in skip..skip.saturating_add(1_000) {
        let Some(from) = pass.checked_mul(index as Samples).and_then(|e| e.checked_add(shift)) else { break };
        if from >= len {
            break;
        }
        if index > 0 && pass.min(len - from) < pass / 8 {
            break;
        }
        let first = from.max(0);
        let end = from.saturating_add(pass).min(len);
        if end <= first {
            continue;
        }
        // Where this pass lies on the timeline, cut to the punch.
        let on = Range::new(start.saturating_add(first - from), start.saturating_add(end - from));
        if let Some(on) = punch.map_or(Some(on), |p| on.intersect(&p)).filter(|r| !r.is_empty()) {
            let back = start.saturating_sub(from);
            kept.push((index, Range::new(on.start.saturating_sub(back), on.end.saturating_sub(back)), on.start));
        }
    }
    kept
}

/// Where a take recording from `start` shows while it holds `len` samples, as it would be placed
/// without device timing or the record offset (the placement offset is applied when the take is
/// finished): just the pass under way when loop recording in passes of `pass`, within the `punch`
/// range. Returns the timeline position of its first sample and the span it covers.
pub fn live_span(start: Samples, pass: Option<Samples>, punch: Option<Range>, len: Samples) -> Option<(Samples, Range)> {
    let origin = start.saturating_sub(pass.filter(|p| *p > 0).map_or(0, |p| len / p * p));
    let span = Range::new(start, origin.saturating_add(len));
    Some((origin, span.intersect(&punch.unwrap_or(span))?))
}

#[cfg(test)]
mod record_tests {
    use super::super::plan_takes;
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
        // A last pass shorter than an eighth of the loop is dropped, as without an offset.
        assert_eq!(kept_spans(1_000, 100, 1_349, Some(400), None).len(), 3);
        assert_eq!(kept_spans(1_000, 100, 1_350, Some(400), None).len(), 4);
        // Capture that began late leaves the first pass short at its front.
        assert_eq!(kept_spans(1_000, -40, 800, Some(400), None)[0], (0, Range::new(0, 360), 1_040));
    }

    #[test]
    fn loop_passes_are_cut_to_the_punch() {
        // Passes of 400 from 1_000 (the loop 1_000..1_400), the take's sample 100 at the loop
        // start; the punch 1_100..1_200 keeps 100 samples of each pass, where they were played.
        let punch = Some(Range::new(1_100, 1_200));
        let passes = kept_spans(1_000, 100, 1_300, Some(400), punch);
        assert_eq!(passes, [(0, Range::new(200, 300), 1_100), (1, Range::new(600, 700), 1_100), (2, Range::new(1_000, 1_100), 1_100)]);
        // Capture that began 250 samples late missed the punch in the first pass.
        assert_eq!(kept_spans(1_000, -250, 550, Some(400), punch), [(1, Range::new(250, 350), 1_100)]);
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
            takes: vec![Take { track: vox, path: take.clone(), channels: 1, input_offset: 0 }],
        };
        place_recording(&mut e, &plan, vec![(vox, take)]);
        let clips: Vec<_> = e.session().track(vox).unwrap().clips().iter().map(|c| (c.start, c.length, c.source_offset())).collect();
        assert_eq!(clips, vec![(0, 1_400, 0), (1_400, 200, 400), (1_600, 1_400, 1_600)]);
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
            takes: vec![Take { track: vox, path: take.clone(), channels: 1, input_offset: 0 }],
        };
        let placed = place_recording(&mut e, &plan, vec![(vox, take)]);
        assert!(placed.is_empty());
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
            takes: vec![Take { track: vox, path: path.to_path_buf(), channels: 1, input_offset: 0 }],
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
            takes: vec![Take { track: vox, path: first.clone(), channels: 1, input_offset: 0 }],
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
            takes: vec![Take { track: vox, path: path.to_path_buf(), channels: 1, input_offset: 0 }],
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

        // The take's input offset counts with the record offset: -400 with -600 moves it all.
        let by_input = dir.join("Vox_05.wav");
        write_take(&by_input, 1_000);
        let mut moved = plan(0, -600, &by_input);
        moved.takes[0].input_offset = -400;
        let done = finish_recording(&mut e, &moved, vec![(vox, by_input.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset == [by_input.clone()], "the two offsets moved the whole take before the record start");
        assert!(by_input.exists(), "its file stays: a mistyped pair of offsets must not cost the recording");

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
            takes: vec![Take { track: vox, path: path.to_path_buf(), channels: 1, input_offset: 0 }],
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

    /// A punch moved out by its input's offset, alone or added to the record offset (192,000
    /// together, 4 s at 48 kHz), keeps its file; a pre-roll stop with an input offset is still
    /// removed. Only the take that lost its audio is reported.
    #[test]
    fn a_punch_moved_out_by_both_offsets_keeps_its_file() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-input-offset-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let gtr = armed(&mut e, "Gtr", "mono", "In 2");
        let plan = |start: Samples, record_offset: Samples, takes: Vec<Take>| Recording {
            start,
            pass: None,
            punch: Some(Range::new(48_000, 240_000)),
            placement_offset: -record_offset,
            record_offset,
            rate: 48_000,
            takes,
        };
        let take = |track, path: &Path, input_offset| Take { track, path: path.to_path_buf(), channels: 1, input_offset };
        // A 3 s punch from the punch-in, its input at +96,000 on top of a +96,000 record offset:
        // it lands 4 s late, past the punch range. The guitar's input has none and keeps its punch.
        let (v, g) = (dir.join("Audio Files/Vox_01.wav"), dir.join("Audio Files/Gtr_01.wav"));
        write_take(&v, 144_000);
        write_take(&g, 144_000);
        let both = plan(48_000, 96_000, vec![take(vox, &v, 96_000), take(gtr, &g, 0)]);
        let done = finish_recording(&mut e, &both, vec![(vox, v.clone()), (gtr, g.clone())]);
        assert_eq!(done.clips.len(), 1, "the guitar's take is placed");
        assert_eq!(done.kept_for_offset, vec![v.clone()], "only the vocal's is reported");
        assert!(v.exists() && g.exists());

        // The input offset alone moves a 1 s punch at the end of the range out.
        let alone = dir.join("Audio Files/Vox_02.wav");
        write_take(&alone, 48_000);
        let done = finish_recording(&mut e, &plan(192_000, 0, vec![take(vox, &alone, 96_000)]), vec![(vox, alone.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset == [alone.clone()] && alone.exists());

        // Stopped in the pre-roll: before the punch-in with the offsets or without them.
        let preroll = dir.join("Audio Files/Vox_03.wav");
        write_take(&preroll, 20_000);
        let done = finish_recording(&mut e, &plan(0, 5_000, vec![take(vox, &preroll, 5_000)]), vec![(vox, preroll.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset.is_empty());
        assert!(!preroll.exists(), "a pre-roll stop still cleans up");

        // Stopped 0.5 s before the punch-in with the input at -96,000: the tail kept the input
        // open 96,000 samples longer, and the Stop cut the punch range to nothing at the
        // punch-in, so the tail doesn't count as audio the take would have kept without it.
        let tailed = dir.join("Audio Files/Vox_04.wav");
        write_take(&tailed, 120_000);
        let mut stopped = plan(0, 0, vec![take(vox, &tailed, -96_000)]);
        stopped.punch = Some(Range::new(48_000, 48_000));
        let done = finish_recording(&mut e, &stopped, vec![(vox, tailed.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset.is_empty());
        assert!(!tailed.exists(), "a pre-roll stop with a negative input offset still cleans up");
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
            takes: vec![Take { track: vox, path: path.to_path_buf(), channels: 1, input_offset: 0 }],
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
            takes: vec![Take { track: vox, path: take.clone(), channels: 1, input_offset: 0 }],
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
            takes: vec![Take { track: vox, path: take.clone(), channels: 1, input_offset: 0 }],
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
            takes: vec![Take { track: vox, path: take.clone(), channels: 1, input_offset: 0 }],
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
            takes: vec![
                Take { track: vox, path: saved.clone(), channels: 1, input_offset: 0 },
                Take { track: bass, path: early.clone(), channels: 1, input_offset: 0 },
            ],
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
            takes: vec![Take { track: vox, path: take.clone(), channels: 1, input_offset: 0 }],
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
                vec![clip("Vox_01-3", 1_000, 100, 400)],
            ]
        );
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
        assert_eq!((clips.len(), problems), (2, Vec::<String>::new()), "the third file is outside the punch: never read");
        assert_eq!(heard(&e, vox), [vec![0.1, 0.2]]);

        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        write_take_of(&files[2], 300, 0.3);
        let take: Vec<_> = files.iter().map(measured).collect();
        std::fs::remove_file(&files[1]).unwrap();
        let (clips, _, problems) = place_take(e.session_mut(), vox, take, 0, 0, None, Some(Range::new(100, 800)), true);
        assert_eq!(clips.len(), 1, "the take ends at the file that can't be decoded");
        assert!(problems.len() == 1 && problems[0].contains("Vox_01-2.wav"), "{problems:?}");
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

    /// A take file of `frames` samples, silent but for one pulse at `pulse`.
    fn write_pulse(path: &Path, frames: usize, pulse: usize) {
        let mut bytes = craft_audio::wav_float_header(48_000, 1, frames as u64).unwrap();
        bytes.extend((0..frames).flat_map(|i| if i == pulse { 0.5f32 } else { 0.0 }.to_le_bytes()));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// Where the pulse in the first clip on `track` plays on the timeline.
    fn pulse_at(e: &Engine, track: TrackId, pulse: Samples) -> Samples {
        let (_, start, _, source_offset) = passes(e, track)[0][0].clone();
        start + pulse - source_offset
    }

    /// The same sound recorded on an analog and a digital input in one pass: the digital input
    /// has no converter delay, so its pulse is 42 samples earlier in its take. Its input offset
    /// of 42 places that take 42 samples later, on top of the pass's placement offset, and both
    /// pulses land where the sound was played; the analog take, with no input offset, is placed
    /// as it was. Without input offsets both takes are placed by the plan alone.
    #[test]
    fn an_input_offset_moves_only_the_takes_from_its_inputs() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-input-offset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (analog_file, digital_file) = (dir.join("Audio Files/Analog_01.wav"), dir.join("Audio Files/Digital_01.wav"));
        // Placement offset 600: the analog pulse at take sample 4_600 belongs at 5_000.
        write_pulse(&analog_file, 20_000, 4_600);
        write_pulse(&digital_file, 20_000, 4_558);
        let mut e = Engine::default();
        let analog = armed(&mut e, "Analog", "mono", "In 6");
        let digital = armed(&mut e, "Digital", "mono", "In 15");
        let take = |track, path: &PathBuf, input_offset| Take { track, path: path.clone(), channels: 1, input_offset };
        let placed = |e: &mut Engine, digital_offset| {
            let takes = vec![take(analog, &analog_file, 0), take(digital, &digital_file, digital_offset)];
            let plan = Recording { start: 1_000, pass: None, punch: None, placement_offset: 600, record_offset: 0, rate: 48_000, takes };
            place_recording(e, &plan, vec![(analog, analog_file.clone()), (digital, digital_file.clone())]);
            let at = (pulse_at(e, analog, 4_600), pulse_at(e, digital, 4_558));
            e.execute("edit.undo", &json!({})).unwrap();
            at
        };
        assert_eq!(placed(&mut e, 0), (5_000, 4_958), "one figure for both inputs: the digital take is 42 early");
        assert_eq!(placed(&mut e, 42), (5_000, 5_000), "the digital input's offset lines it up");
        // A negative input offset places the take earlier by as much.
        assert_eq!(placed(&mut e, -100), (5_000, 4_858));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two inputs with different offsets in one pass, a punch and a loop: each take moves by its
    /// own offset, cut to the punch where it was played, and every loop pass of a take moves with it.
    #[test]
    fn takes_with_different_input_offsets_land_each_by_its_own() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-input-offsets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (a_file, b_file) = (dir.join("Audio Files/A_01.wav"), dir.join("Audio Files/B_01.wav"));
        write_take(&a_file, 2_000);
        write_take(&b_file, 2_000);
        let mut e = Engine::default();
        let a = armed(&mut e, "A", "mono", "In 1");
        let b = armed(&mut e, "B", "mono", "In 9");
        let takes = vec![
            Take { track: a, path: a_file.clone(), channels: 1, input_offset: 30 },
            Take { track: b, path: b_file.clone(), channels: 1, input_offset: -20 },
        ];
        let files = || vec![(a, a_file.clone()), (b, b_file.clone())];
        // A punch: take A covers 1_030.., take B 980..; the punch keeps 1_100..1_300 of each.
        let plan =
            Recording { start: 1_000, pass: None, punch: Some(Range::new(1_100, 1_300)), placement_offset: 0, record_offset: 0, rate: 48_000, takes };
        place_recording(&mut e, &plan, files());
        assert_eq!(passes(&e, a), [vec![("A_01".into(), 1_100, 200, 70)]]);
        assert_eq!(passes(&e, b), [vec![("B_01".into(), 1_100, 200, 120)]]);
        e.execute("edit.undo", &json!({})).unwrap();
        // Loop passes of 800 from 1_000 and a placement offset of 100: each take's passes start
        // at the loop start from its own sample (100 - 30 = 70 for A, 100 + 20 = 120 for B).
        let plan = Recording { start: 1_000, pass: Some(800), punch: None, placement_offset: 100, ..plan };
        place_recording(&mut e, &plan, files());
        assert_eq!(passes(&e, a)[0], [("A_01".into(), 1_000, 800, 70)]);
        assert_eq!(passes(&e, a)[1], [("A_01".into(), 1_000, 800, 870)]);
        assert_eq!(passes(&e, b)[0], [("B_01".into(), 1_000, 800, 120)]);
        assert_eq!(passes(&e, b)[1], [("B_01".into(), 1_000, 800, 920)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A plan autosaved before input offsets existed reads with none, and one saved with them
    /// keeps them, so a take recovered after a crash is placed as the finished pass would have.
    #[test]
    fn a_plan_keeps_its_input_offsets_and_an_older_one_has_none() {
        let take = Take { track: TrackId(3), path: PathBuf::from("Vox_01.wav"), channels: 2, input_offset: 42 };
        let plan = Recording { start: 0, pass: None, punch: None, placement_offset: 0, record_offset: 0, rate: 48_000, takes: vec![take] };
        let saved = serde_json::to_value(&plan).unwrap();
        assert_eq!(serde_json::from_value::<Recording>(saved.clone()).unwrap(), plan);
        let mut older = saved;
        older["takes"][0].as_object_mut().unwrap().remove("input_offset");
        assert_eq!(serde_json::from_value::<Recording>(older).unwrap().takes[0].input_offset, 0);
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
        super::super::session::save_session_copy(&e, &copy).unwrap();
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
}
