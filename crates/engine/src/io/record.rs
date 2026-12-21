#[cfg(test)]
use super::import::add_source;
use super::import::{MAX_IMPORT_SAMPLES, add_source_audio};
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
    /// The input's sample rate, which the take files are written at.
    pub rate: u32,
    pub takes: Vec<Take>,
    /// Loop recording also copies each take but the last to a new playlist of its track
    /// (Preferences › Operation › Create New Playlists when Loop Recording, as it was when
    /// recording started); the last one is on the track's playlist.
    /// Autosave plans written before this field read as off.
    #[serde(default)]
    pub new_playlists: bool,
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
pub fn take_part(first: &Path, part: usize) -> PathBuf {
    let mut name = first.file_stem().unwrap_or_default().to_os_string();
    name.push(format!("-{part}.wav"));
    first.with_file_name(name)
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

/// What [`place_recording`] placed: the clips, what went wrong reading or decoding a take file,
/// and what went wrong writing a loop take beside it (each also goes to the engine's messages). A
/// take whose file failed to read ends at that file; a loop take that could not be written is
/// still placed, kept in memory until a save writes it into Audio Files.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct PlacedRecording {
    pub clips: Vec<soundcraft_model::ClipId>,
    pub load_errors: Vec<String>,
    pub write_errors: Vec<String>,
    /// The numbered takes a loop recording placed: the most any one track placed (one per kept
    /// pass, however many files each is kept in).
    pub loop_takes: usize,
    /// The new playlists a loop recording with [`Recording::new_playlists`] adds, each track's in
    /// order, one per take but the last: not added yet after [`finish_recording`], which leaves
    /// them to [`add_loop_playlists`]. Their clips join [`PlacedRecording::clips`] once added.
    pub new_playlists: Vec<(TrackId, Vec<Clip>)>,
}

/// What [`place_take`] placed from one track's take.
#[derive(Debug, Default)]
struct PlacedTake {
    clips: Vec<soundcraft_model::ClipId>,
    /// The take's files nothing was placed from.
    unused: Vec<PathBuf>,
    load_errors: Vec<String>,
    write_errors: Vec<String>,
    /// Loop recording: the numbered takes placed.
    loop_takes: usize,
    /// Loop recording with new playlists: the clips of each one, to add as a step of their own.
    playlists: Vec<Vec<Clip>>,
}

/// Place recorded take files as `plan` says, as one undo step ("Record"), and then the new
/// playlists of a loop recording, if any, as a second one ([`add_loop_playlists`]). A recording
/// that places no clip (a loop take stopped before the middle of its first pass, or one whose file
/// could not be read) adds no step.
pub fn place_recording(e: &mut Engine, plan: &Recording, takes: Vec<(TrackId, PathBuf)>) -> PlacedRecording {
    let mut placed = add_recording_in(e, plan.start, takes, plan.pass, plan.punch, plan.new_playlists).0;
    add_loop_playlists(e, &mut placed);
    placed
}

/// Add the new playlists a loop recording left in `placed` ([`PlacedRecording::new_playlists`]),
/// as an undo step of their own ("New Playlists") after the recording's: the first Undo removes
/// just them, and the track's playlist keeps the last take until the next Undo ("Record"). Each is
/// named after its track, `<track>.NN`, as a new playlist is.
pub fn add_loop_playlists(e: &mut Engine, placed: &mut PlacedRecording) {
    if placed.new_playlists.is_empty() {
        return;
    }
    let before = e.session_arc();
    for (tid, clips) in std::mem::take(&mut placed.new_playlists) {
        let s = e.session_mut();
        let Some(t) = s.track_mut(tid) else { continue };
        let mut playlist = soundcraft_model::Playlist::new(format!("{}.{:02}", t.name, t.playlists.len() + 1));
        placed.clips.extend(clips.iter().map(|c| c.id));
        playlist.clips = clips;
        t.playlists.push(playlist);
    }
    e.push_undo("New Playlists", before);
}

/// [`place_recording`] at the end of a pass, which then deletes the files of each take nothing was
/// placed from: a pass stopped in the pre-roll, before the punch range, leaves no file behind. A
/// take with a placed clip keeps all its files, even those that hold only pre-roll: until the
/// finished session is saved, recovering an interrupted session finds the take from its first
/// file on. A take with a file that couldn't be read (that is reported) is kept, and so is a file
/// a source names, in the session, in a document Undo or Redo can bring back, or in the session
/// as last saved. The new playlists of a loop recording are left in the result, for the caller to
/// add once anything else the pass recorded has joined the "Record" step ([`add_loop_playlists`]).
pub fn finish_recording(e: &mut Engine, plan: &Recording, takes: Vec<(TrackId, PathBuf)>) -> PlacedRecording {
    let (placed, unused) = add_recording_in(e, plan.start, takes, plan.pass, plan.punch, plan.new_playlists);
    if unused.is_empty() {
        return placed;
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
    placed
}

/// Turn recorded take files into clips at `start`, as one undo step ("Record"); each file is the
/// source of its clips. `takes` are grouped by track; a track's files, in the order given (the
/// recorder's order: first file, then [`take_part`] 2, 3, …), are one take that went on in a new
/// file when one was full, and its clips are cut where one file ends and the next begins. A file
/// that can't be read ends its take there: where the files after it go depends on its length. With
/// `pass` (loop recording), a take becomes one numbered take per complete pass plus a final
/// partial pass past its midpoint (at most 1000), each a file of its own in the Clip List (more
/// than one for a pass longer than the session loads from one file), and the last one goes on the
/// track's playlist (`place_loop_takes`).
pub fn add_recording(e: &mut Engine, start: Samples, takes: Vec<(TrackId, PathBuf)>, pass: Option<Samples>) -> Vec<soundcraft_model::ClipId> {
    add_recording_in(e, start, takes, pass, None, false).0.clips
}

/// [`add_recording`] with an optional selection: a punch cuts each clip to it, so the material
/// around the punch isn't overwritten; a loop's passes start at it, after any pre-roll. Also
/// returns the files of the takes nothing was placed from, whose files could all be read.
fn add_recording_in(
    e: &mut Engine,
    start: Samples,
    takes: Vec<(TrackId, PathBuf)>,
    pass: Option<Samples>,
    punch: Option<Range>,
    new_playlists: bool,
) -> (PlacedRecording, Vec<PathBuf>) {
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
    // Without a loop or a punch every file is placed whole, so each is loaded once, here. With
    // one, each file's length is read from its header first; a file is loaded once the take is
    // laid out and it holds a kept span, one file at a time, so a punch on a take of several files
    // loads no more than the files it keeps. A file long enough to stream, at the session's rate,
    // plays from disk when `stream` allows ([`load_take`]); any other is decoded into memory.
    let every_file_placed = pass.is_none() && punch.is_none();
    let mut out = PlacedRecording::default();
    let mut unused = Vec::new();
    for (tid, paths) in tracks {
        let mut files = Vec::new();
        let count = paths.len();
        for path in paths {
            let read = if every_file_placed { read_take_file(&path, hz, stream) } else { measure_take_file(&path, hz) };
            // Where the files after an unreadable one go depends on its length: the take ends there.
            match read {
                Ok(file) => files.push(file),
                Err(err) => {
                    out.load_errors.push(err.to_string());
                    break;
                }
            }
        }
        let all_read = files.len() == count;
        let placed = place_take(e.session_mut(), tid, files, start, pass, punch, stream, new_playlists);
        out.load_errors.extend(placed.load_errors);
        out.write_errors.extend(placed.write_errors);
        out.clips.extend(placed.clips);
        out.loop_takes = out.loop_takes.max(placed.loop_takes);
        out.new_playlists.extend(placed.playlists.into_iter().map(|clips| (tid, clips)));
        if all_read {
            unused.extend(placed.unused);
        }
    }
    for problem in out.load_errors.iter().chain(&out.write_errors) {
        e.message(problem.clone());
    }
    if !out.clips.is_empty() {
        e.push_undo("Record", before);
    }
    (out, unused)
}

/// One file of a take: its length at the session's rate (`hz`), whether it is recorded at
/// another rate, and its audio at the session's rate once loaded.
struct TakeFile {
    path: PathBuf,
    len: Samples,
    resampled: bool,
    audio: Option<Arc<SourceAudio>>,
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

/// A take file loaded ([`load_take`]), at the session's rate `hz`.
fn read_take_file(path: &Path, hz: u32, stream: bool) -> Result<TakeFile, EngineError> {
    let (audio, resampled) = load_take(path, hz, stream)?;
    let len = i64::try_from(soundcraft_mix::source_frames(&audio)).unwrap_or(0);
    Ok(TakeFile { path: path.to_path_buf(), len, resampled, audio: Some(audio) })
}

/// A take file's length at the session's rate `hz`, from its header alone ([`probe_file`]).
fn measure_take_file(path: &Path, hz: u32) -> Result<TakeFile, EngineError> {
    let info = probe_file(path)?;
    let resampled = info.sample_rate != hz && info.sample_rate > 0;
    let frames = usize::try_from(info.frames).unwrap_or(usize::MAX);
    let len = if resampled { soundcraft_dsp::offline::resampled_len(frames, info.sample_rate, hz) } else { frames };
    Ok(TakeFile { path: path.to_path_buf(), len: i64::try_from(len).unwrap_or(i64::MAX), resampled, audio: None })
}

/// Place one track's take, from its files in order, as [`add_recording_in`] says. A file that
/// holds a kept span and isn't loaded yet is loaded now; one that can't be ends the take there,
/// as an unreadable file does, and what went wrong is returned beside the clips, with the take's
/// files when nothing at all was placed from it.
#[allow(clippy::too_many_arguments)]
fn place_take(
    s: &mut Session,
    tid: TrackId,
    files: Vec<TakeFile>,
    start: Samples,
    pass: Option<Samples>,
    punch: Option<Range>,
    stream: bool,
    new_playlists: bool,
) -> PlacedTake {
    let mut problems = Vec::new();
    // A track deleted while it recorded gets nothing: none of its files is placed from.
    if s.track(tid).is_none() {
        return PlacedTake { unused: files.into_iter().map(|f| f.path).collect(), ..PlacedTake::default() };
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
    // what each pass keeps, as a span of the take, and where that span starts on the timeline.
    let kept_of = |len| -> Vec<_> {
        recording_clips(start, len, pass, punch)
            .into_iter()
            .map(|(index, offset, clip_start, clip_len)| (index, Range::new(offset, offset.saturating_add(clip_len)), clip_start))
            .collect()
    };
    if pass.is_some() {
        return place_loop_take(s, tid, files, &kept_of, stream, new_playlists);
    }
    let kept_passes = kept_of(len);
    let mut sources = Vec::new();
    let mut unused = Vec::new();
    for (file, span) in files {
        if !kept_passes.iter().any(|(_, kept, _)| kept.intersect(&span).is_some()) {
            unused.push(file.path);
            continue;
        }
        let read = match file.audio {
            Some(audio) => Ok(audio),
            None => load_take(&file.path, hz, stream).map(|(audio, _)| audio),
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
        let name = file.path.file_stem().and_then(OsStr::to_str).unwrap_or("Take").to_string();
        let src = add_source_audio(s, &name, audio, Some(&file.path.to_string_lossy()), FileFormat::Wav);
        if let Some(x) = s.sources.last_mut() {
            x.unsaved = file.resampled;
        }
        sources.push((src, name, span));
    }
    let mut out = Vec::new();
    for (_, kept, clip_start) in kept_passes {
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
    PlacedTake { clips: out, unused, load_errors: problems, ..PlacedTake::default() }
}

/// [`place_take`] for a loop recording: the take's files that hold a kept pass (`kept_of` the
/// take's length, as measured from the headers) are decoded (each pass is copied out of them), and
/// the passes are placed as numbered takes ([`place_loop_takes`]). A file that can't be decoded,
/// or holds less than its header said, ends the take there, and the passes are worked out again
/// from what was decoded: a pass it cuts short is kept only past its middle, as when recording
/// stops. When no pass is kept (a loop take stopped before the middle of its first pass), the
/// take's files are returned as unused, so a finished recording removes them; a kept take keeps
/// them all.
fn place_loop_take(
    s: &mut Session,
    tid: TrackId,
    files: Vec<(TakeFile, Range)>,
    kept_of: &dyn Fn(Samples) -> Vec<(Samples, Range, Samples)>,
    stream: bool,
    new_playlists: bool,
) -> PlacedTake {
    let hz = s.sample_rate.hz();
    let mut problems = Vec::new();
    let mut kept_passes = kept_of(files.last().map_or(0, |(_, span)| span.end));
    // The takes are named after the take's first file, even one that holds only pre-roll.
    let stem = files.first().and_then(|(f, _)| f.path.file_stem()).and_then(OsStr::to_str).unwrap_or("Take").to_string();
    let mut decoded = Vec::new();
    let mut unused = Vec::new();
    for (file, span) in files {
        if !kept_passes.iter().any(|(_, kept, _)| kept.intersect(&span).is_some()) {
            unused.push(file.path);
            continue;
        }
        let buf = match decode_take(&file.path, hz) {
            Ok((buf, _)) => buf,
            Err(err) => {
                problems.push(err.to_string());
                break;
            }
        };
        // (its passes stay within what it holds, should the header have said more)
        let span = Range::new(span.start, span.start.saturating_add(i64::try_from(buf.frames()).unwrap_or(0).min(span.len())));
        decoded.push((file.path, buf, span));
    }
    // How far the decoded files run on from one to the next without a gap.
    let mut covered = decoded.first().map_or(0, |(_, _, span)| span.start);
    for (_, _, span) in &decoded {
        if span.start != covered {
            break;
        }
        covered = span.end;
    }
    if kept_passes.last().is_some_and(|(_, kept, _)| kept.end > covered) {
        kept_passes = kept_of(covered);
    }
    let unused = if decoded.is_empty() && problems.is_empty() { unused } else { Vec::new() };
    let placed = place_loop_takes(s, tid, &stem, &decoded, &kept_passes, new_playlists, stream, MAX_IMPORT_SAMPLES);
    PlacedTake { unused, load_errors: problems, ..placed }
}

/// Place a loop recording's passes (`kept`: pass index, span of the take, timeline start) from the
/// take's decoded files, as numbered takes. Each pass becomes a take of its own in the Clip List,
/// named after the take's first file (`stem`) and numbered in order (`Vox_01-01`, `Vox_01-02`, …),
/// holding just that pass's audio; the take's files on disk keep all of it, pre-roll included. The
/// most recent take goes on the track's active playlist, over the loop range, among the rest of the
/// track's material, and that playlist stays active; the earlier takes are left in the Clip List.
/// With `new_playlists`, each earlier take is also copied to a new playlist of its own, returned
/// to be added as a step of its own ([`add_loop_playlists`]); the last take is on the track's
/// playlist only, and a final pass not kept gets none. The session has no
/// Clip List entry for a clip on no playlist, so each take is its own audio file, `<name>.wav`
/// beside the take's files. A take longer than one file the session can load again (`limit`
/// samples, frames × channels) goes on in more, `<name>-2.wav`, `<name>-3.wav`, …, as the
/// recorder's files do ([`take_part`]), and its clips run end to end. A take file long enough to
/// stream plays from disk when `stream` allows, as a finished recording does ([`load_take`]), so
/// a long loop recording is not held in memory once placed.
/// Returns the clips placed, what went wrong writing a take's files, how many takes it placed and
/// the new playlists' clips.
#[allow(clippy::too_many_arguments)]
fn place_loop_takes(
    s: &mut Session,
    tid: TrackId,
    stem: &str,
    decoded: &[(PathBuf, AudioBuffer, Range)],
    kept: &[(Samples, Range, Samples)],
    new_playlists: bool,
    stream: bool,
    limit: usize,
) -> PlacedTake {
    let mut problems = Vec::new();
    let hz = s.sample_rate.hz();
    let channels = decoded.first().map_or(0, |(_, buf, _)| usize::from(buf.num_channels()));
    let dir = decoded.first().and_then(|(path, ..)| path.parent());
    let mut takes = Vec::new();
    for (_, pass, at) in kept {
        let mut audio = vec![Vec::new(); channels];
        let mut end = pass.start;
        for (_, buf, span) in decoded {
            let Some(piece) = pass.intersect(span) else { continue };
            // A pass runs on from one file into the next; past a file that couldn't be read it ends.
            if piece.start != end {
                break;
            }
            let from = usize::try_from(piece.start - span.start).unwrap_or(0);
            let to = from.saturating_add(usize::try_from(piece.len()).unwrap_or(0));
            for (out, channel) in audio.iter_mut().zip(&buf.channels) {
                out.extend_from_slice(channel.get(from..to).unwrap_or_default());
            }
            end = piece.end;
        }
        let len = end - pass.start;
        if len <= 0 {
            continue;
        }
        let take = format!("{stem}-{:02}", takes.len() + 1);
        // At most this many frames to a file, so each loads again; the last file holds the rest.
        let most = (limit / channels.max(1)).max(1);
        let mut files = Vec::new();
        let mut from = 0;
        while from < audio.first().map_or(0, Vec::len) {
            let to = from.saturating_add(most);
            let part = files.len() + 1;
            let name = if part == 1 { take.clone() } else { format!("{take}-{part}") };
            let buf =
                AudioBuffer { sample_rate: hz, channels: audio.iter().map(|c| c.get(from..to.min(c.len())).unwrap_or_default().to_vec()).collect() };
            let frames = i64::try_from(buf.frames()).unwrap_or(0);
            // The take is written beside the take's files, so the session (and its autosaves) use
            // it in place; should that fail, it is written into Audio Files on the next save instead.
            let stored = dir.and_then(|dir| write_take_audio(dir, &name, &buf).inspect_err(|err| problems.push(err.to_string())).ok());
            // A written file long enough to stream plays from it; any other take is kept in memory.
            let streamed = stored.as_deref().filter(|_| stream).and_then(|path| {
                let path = Path::new(path);
                crate::file_access::check_read(path).ok()?;
                super::session::stream_file(path, hz).ok().flatten()
            });
            let audio = streamed.unwrap_or_else(|| Arc::new(SourceAudio::new(buf)));
            // Registered by its file name: the source keeps the name's stem, which for a bare name
            // would end at a period in the track's name (`Vox.Main_01-01` would become `Vox`).
            let src = add_source_audio(s, &format!("{name}.wav"), audio, stored.as_deref(), FileFormat::Wav);
            if let Some(x) = s.sources.last_mut() {
                x.unsaved = stored.is_none();
            }
            files.push((src, name, at.saturating_add(i64::try_from(from).unwrap_or(i64::MAX)), frames));
            from = to;
        }
        takes.push(files);
    }
    let mut out = Vec::new();
    for (src, name, at, len) in takes.last().into_iter().flatten() {
        let cid = s.new_clip_id();
        crate::edit::place_clip(s, tid, Clip::audio(cid, name.as_str(), *src, 0, *at, *len));
        out.push(cid);
    }
    let mut playlists = Vec::new();
    if new_playlists {
        for files in &takes[..takes.len().saturating_sub(1)] {
            playlists.push(files.iter().map(|(src, name, at, len)| Clip::audio(s.new_clip_id(), name.as_str(), *src, 0, *at, *len)).collect());
        }
    }
    PlacedTake { clips: out, write_errors: problems, loop_takes: takes.len(), playlists, ..PlacedTake::default() }
}

/// Write a loop take's audio as `<name>.wav` in `dir` (32-bit float, as a save writes audio), never
/// over another file: an existing one is used only if it holds these very samples (a recovered
/// recording placed again). Returns the file's path.
fn write_take_audio(dir: &Path, name: &str, buf: &AudioBuffer) -> Result<String, EngineError> {
    let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32);
    let bytes = craft_audio::encode(buf, &opts).map_err(|err| EngineError::Io(format!("{}: {err}", dir.join(name).display())))?;
    let (file, _) = super::store_wav(dir, name, &bytes)?;
    Ok(dir.join(file).to_string_lossy().into_owned())
}

/// The pass index, offset in the take, timeline start, and length of each clip a take of `len`
/// samples recorded from `origin` keeps. Without `pass` it is the take within `selection` (a
/// punch). With `pass` (loop recording), passes start at the selection, after any pre-roll; each
/// complete pass is kept, and a partial final pass only past its midpoint (at most 1000 passes).
/// The take's files keep all the audio.
fn recording_clips(origin: Samples, len: Samples, pass: Option<Samples>, selection: Option<Range>) -> Vec<(Samples, Samples, Samples, Samples)> {
    let audio = Range::new(origin, origin.saturating_add(len));
    let Some(pass) = pass.filter(|p| *p > 0) else {
        let range = selection.unwrap_or_else(|| Range::new(origin, audio.end));
        return audio.intersect(&range).map(|kept| (0, kept.start.saturating_sub(origin), kept.start, kept.len())).into_iter().collect();
    };
    let start = selection.map_or(origin, |range| range.start);
    let mut clips = Vec::new();
    for index in 0..1_000 {
        let Some(elapsed) = pass.checked_mul(index) else { break };
        let from = start.saturating_add(elapsed);
        if audio.end.saturating_sub(from) <= pass / 2 {
            break;
        }
        if let Some(kept) = audio.intersect(&Range::new(from, from.saturating_add(pass))) {
            let clip_start = kept.start.saturating_sub(elapsed);
            let trim = clip_start.saturating_neg().max(0);
            if kept.len() > trim {
                clips.push((index, kept.start.saturating_sub(origin).saturating_add(trim), clip_start.max(0), kept.len() - trim));
            }
        }
    }
    clips
}

/// Where a take recording from `start` shows while it holds `len` samples, as it will be placed:
/// just the pass under way when loop recording in passes of `pass` (which start at the selection
/// `punch`, after any pre-roll), within the `punch` range otherwise.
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
    use super::super::plan_takes;
    use super::*;
    use serde_json::json;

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

    /// The samples [`write_take`] writes into a file of `frames`.
    fn ramp(frames: usize) -> Vec<f32> {
        (0..frames).map(|i| i as f32 / frames as f32 - 0.5).collect()
    }

    /// The loop takes in the Clip List: each take's own entry, by name, with its audio.
    fn loop_takes(e: &Engine, take: &str) -> Vec<(String, Vec<f32>)> {
        let s = e.session();
        let prefix = format!("{take}-");
        s.sources
            .iter()
            .filter(|x| x.name.strip_prefix(&prefix).is_some_and(|n| n.len() == 2 && n.bytes().all(|b| b.is_ascii_digit())))
            .map(|x| (x.name.clone(), s.pool.get(x.id).map(|a| a.buffer.channels[0].clone()).unwrap_or_default()))
            .collect()
    }

    #[test]
    fn a_loop_take_becomes_one_numbered_take_per_pass_and_autosaves_in_place() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-take-{}", std::process::id()));
        let path = dir.join("Audio Files/Vox_01.wav");
        write_take(&path, 1_050);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        assert_eq!(add_recording(&mut e, 1_000, vec![(vox, path.clone())], Some(400)).len(), 1, "only the last take is on the track");
        assert_eq!(save_copy(&e, &dir.join("Untitled.scraft").to_string_lossy()).unwrap(), 0);
        let t = e.session().track(vox).unwrap();
        assert_eq!((t.playlists.len(), t.active_playlist), (1, 0), "no playlist is added");
        assert_eq!(passes(&e, vox), [vec![("Vox_01-03".to_string(), 1_000, 250, 0)]]);
        let takes: Vec<_> = loop_takes(&e, "Vox_01").into_iter().map(|(n, a)| (n, a.len())).collect();
        assert_eq!(takes, [("Vox_01-01".to_string(), 400), ("Vox_01-02".to_string(), 400), ("Vox_01-03".to_string(), 250)]);
        for src in &e.session().sources {
            assert!(!src.unsaved && Path::new(&src.path).is_file() && Path::new(&src.path) != path, "{} is a file of its own", src.name);
        }
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(e.session().track(vox).unwrap().playlists.len(), 1);
        assert!(e.session().track(vox).unwrap().clips().is_empty());
        assert!(e.session().sources.is_empty(), "one undo takes every take out of the Clip List");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A track with material around the loop, three passes after a pre-roll and a fourth stopped
    /// before its middle. Each call has a directory of its own, so tests running at once don't
    /// remove each other's files.
    fn loop_over_material(new_playlists: bool) -> (Engine, TrackId, Vec<f32>, std::path::PathBuf) {
        loop_rounds_over_material(new_playlists, 3)
    }

    /// [`loop_over_material`] with `rounds` complete passes, then a last one stopped before its middle.
    fn loop_rounds_over_material(new_playlists: bool, rounds: usize) -> (Engine, TrackId, Vec<f32>, std::path::PathBuf) {
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-main-{new_playlists}-{}-{call}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let base = dir.join("Audio Files/Base.wav");
        write_take_of(&base, 3_000, 0.5);
        add_recording(&mut e, 0, vec![(vox, base)], None);
        let take = dir.join("Audio Files/Vox_01.wav");
        // 300 samples of pre-roll, the passes, and 50 samples of the next one.
        let len = 300 + 400 * rounds + 50;
        write_take(&take, len);
        let plan = Recording { start: 700, pass: Some(400), punch: Some(Range::new(1_000, 1_400)), rate: 48_000, takes: vec![], new_playlists };
        place_recording(&mut e, &plan, vec![(vox, take)]);
        (e, vox, ramp(len), dir)
    }

    /// After loop recording, the most recent take is on the active playlist, which keeps the rest
    /// of the track's material; the earlier takes stay in the Clip List, numbered in order, each
    /// holding its own pass. One undo takes them all back out.
    #[test]
    fn loop_takes_go_to_the_tracks_playlist_and_the_clip_list() {
        let (mut e, vox, recorded, dir) = loop_over_material(false);
        let t = e.session().track(vox).unwrap();
        assert_eq!((t.playlists.len(), t.active_playlist), (1, 0), "no playlist is added");
        let base = |start, len| ("Base".to_string(), start, len, start);
        assert_eq!(passes(&e, vox), [vec![base(0, 1_000), ("Vox_01-03".to_string(), 1_000, 400, 0), base(1_400, 1_600)]]);
        assert!(t.clips().iter().any(|c| c.name == "Vox_01-03"), "the clip is named after its take");
        let takes = loop_takes(&e, "Vox_01");
        assert_eq!(takes.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["Vox_01-01", "Vox_01-02", "Vox_01-03"]);
        // Each take holds its own pass, after the 300-sample pre-roll.
        for (k, (_, audio)) in takes.iter().enumerate() {
            assert_eq!(audio.as_slice(), &recorded[300 + 400 * k..700 + 400 * k], "take {}", k + 1);
        }
        // (the base clip was one "Record" step; the loop recording adds just one more)
        assert_eq!(e.undo_history()[2..], ["Record", "Record"], "one step");
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(passes(&e, vox), [vec![("Base".to_string(), 0, 3_000, 0)]], "one undo restores the playlist");
        assert!(loop_takes(&e, "Vox_01").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With Create New Playlists when Loop Recording on, each take but the last is also copied to
    /// a new playlist of its own, and a final pass stopped before its middle gets none; the
    /// playlist that was active keeps the last take and stays active. The new playlists are an
    /// undo step of their own after the recording's: the first Undo removes just them, the second
    /// takes the recording back, and Redo brings back each in turn.
    #[test]
    fn earlier_loop_takes_are_also_copied_to_new_playlists_when_asked() {
        for rounds in [3, 4] {
            let (mut e, vox, _, dir) = loop_rounds_over_material(true, rounds);
            let (main, _, _, main_dir) = loop_rounds_over_material(false, rounds);
            let t = e.session().track(vox).unwrap();
            assert_eq!(t.active_playlist, 0, "the main playlist stays active");
            let all = passes(&e, vox);
            let main_playlist = passes(&main, vox)[0].clone();
            assert_eq!(all[0], main_playlist, "the main playlist is as with the preference off");
            assert!(all[0].iter().any(|c| c.0 == format!("Vox_01-{rounds:02}")), "the last take is on the main playlist");
            let copies: Vec<_> = all[1..].iter().map(|p| p.iter().map(|c| (c.0.clone(), c.1, c.2)).collect::<Vec<_>>()).collect();
            let earlier: Vec<_> = (1..rounds).map(|k| vec![(format!("Vox_01-{k:02}"), 1_000, 400)]).collect();
            assert_eq!(copies, earlier, "{rounds} rounds: a new playlist for each round but the last");
            let names: std::collections::BTreeSet<_> = t.playlists.iter().map(|p| p.name.as_str()).collect();
            assert_eq!(names.len(), rounds, "each playlist has a name of its own");
            let takes = loop_takes(&e, "Vox_01").len();
            assert_eq!(takes, rounds, "no take for the pass stopped before its middle");
            assert_eq!(e.undo_history()[2..], ["Record", "Record", "New Playlists"]);
            // The first Undo removes just the new playlists: the main playlist keeps the take.
            e.execute("edit.undo", &json!({})).unwrap();
            assert_eq!(passes(&e, vox), std::slice::from_ref(&main_playlist), "undo #1 removes only the new playlists");
            assert_eq!(loop_takes(&e, "Vox_01").len(), rounds, "the takes stay in the Clip List");
            assert_eq!(e.undo_label(), Some("Record"));
            // The second takes the recording back.
            e.execute("edit.undo", &json!({})).unwrap();
            assert_eq!(passes(&e, vox), [vec![("Base".to_string(), 0, 3_000, 0)]], "undo #2 restores the playlist");
            assert!(loop_takes(&e, "Vox_01").is_empty());
            // Redo brings back the recording, then the new playlists.
            e.execute("edit.redo", &json!({})).unwrap();
            assert_eq!(passes(&e, vox), std::slice::from_ref(&main_playlist), "redo #1: the recording, without the new playlists");
            e.execute("edit.redo", &json!({})).unwrap();
            assert_eq!(passes(&e, vox), all, "redo #2: the new playlists");
            assert_eq!(e.undo_history()[2..], ["Record", "Record", "New Playlists"]);
            let _ = std::fs::remove_dir_all(&dir);
            let _ = std::fs::remove_dir_all(&main_dir);
        }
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
            rate: 48_000,
            takes: vec![Take { track: vox, path: take.clone(), channels: 1 }],
            new_playlists: false,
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
            rate: 48_000,
            takes: vec![Take { track: vox, path: take.clone(), channels: 1 }],
            new_playlists: false,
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
            rate: 48_000,
            takes: vec![Take { track: vox, path: path.to_path_buf(), channels: 1 }],
            new_playlists: false,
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
            rate: 48_000,
            takes: vec![Take { track: vox, path: first.clone(), channels: 1 }],
            new_playlists: false,
        };
        assert_eq!(finish_recording(&mut e, &plan, vec![(vox, first.clone()), (vox, part.clone())]).clips.len(), 1);
        assert!(first.exists() && part.exists(), "both files of the kept take stay");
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
            rate: 48_000,
            takes: vec![Take { track: vox, path: take.clone(), channels: 1 }],
            new_playlists: false,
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
            rate: 48_000,
            takes: vec![Take { track: vox, path: take.clone(), channels: 1 }],
            new_playlists: false,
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
            rate: 48_000,
            takes: vec![Take { track: vox, path: take.clone(), channels: 1 }],
            new_playlists: false,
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
            rate: 48_000,
            takes: vec![Take { track: vox, path: saved.clone(), channels: 1 }, Take { track: bass, path: early.clone(), channels: 1 }],
            new_playlists: false,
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
            rate: 48_000,
            takes: vec![Take { track: vox, path: take.clone(), channels: 1 }],
            new_playlists: false,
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
        let plan =
            Recording { start: 1_000, pass: None, punch: Some(Range::new(1_800, 2_200)), rate: 48_000, takes: Vec::new(), new_playlists: false };
        place_recording(&mut e, &plan, takes);
        assert_eq!(passes(&e, vox), [vec![("Vox_01".into(), 1_800, 200, 800), ("Vox_01-2".into(), 2_000, 200, 0)]]);
        assert_eq!(e.session().sources.len(), sources + 2, "the third file holds nothing inside the punch");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Loop recording: the passes run on across the take's files, and a take that spans two
    /// files holds both parts, in order.
    #[test]
    fn loop_passes_run_on_across_a_takes_files() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-take-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = dir.join("Audio Files/Vox_01.wav");
        let files = [first.clone(), take_part(&first, 2), take_part(&first, 3)];
        for (f, frames) in files.iter().zip([1_000, 1_000, 500]) {
            write_take(f, frames);
        }
        let recorded: Vec<f32> = [1_000, 1_000, 500].into_iter().flat_map(ramp).collect();
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        add_recording(&mut e, 1_000, files.iter().map(|f| (vox, f.clone())).collect(), Some(800));
        assert_eq!(passes(&e, vox), [vec![("Vox_01-03".to_string(), 1_000, 800, 0)]]);
        let takes = loop_takes(&e, "Vox_01");
        assert_eq!(takes.len(), 3);
        for (k, (_, audio)) in takes.iter().enumerate() {
            assert_eq!(audio.as_slice(), &recorded[800 * k..800 * (k + 1)], "take {}", k + 1);
        }
        // The last 100 of an 800-sample pass are not past its midpoint: no fourth take, and the
        // take's last file still holds them.
        assert_eq!(e.session().sources.len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A loop take whose first file holds only pre-roll: nothing is placed from that file, and
    /// the takes are still named after the take's first file.
    #[test]
    fn loop_takes_are_named_after_the_takes_first_file_when_it_holds_only_preroll() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-preroll-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = dir.join("Audio Files/Vox_01.wav");
        let files = [first.clone(), take_part(&first, 2)];
        for (f, frames) in files.iter().zip([300, 1_250]) {
            write_take(f, frames);
        }
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let plan =
            Recording { start: 700, pass: Some(400), punch: Some(Range::new(1_000, 1_400)), rate: 48_000, takes: vec![], new_playlists: false };
        place_recording(&mut e, &plan, files.iter().map(|f| (vox, f.clone())).collect());
        assert_eq!(passes(&e, vox), [vec![("Vox_01-03".to_string(), 1_000, 400, 0)]]);
        let takes: Vec<_> = loop_takes(&e, "Vox_01").into_iter().map(|(n, a)| (n, a.len())).collect();
        assert_eq!(takes, [("Vox_01-01".to_string(), 400), ("Vox_01-02".to_string(), 400), ("Vox_01-03".to_string(), 400)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A track whose name holds a period keeps the whole numbered name for each take in the Clip
    /// List, not just what comes before the period.
    #[test]
    fn loop_takes_keep_their_numbered_names_when_the_track_name_has_a_period() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-period-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Audio Files/Vox.Main_01.wav");
        write_take(&path, 1_050);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox.Main", "mono", "In 1");
        add_recording(&mut e, 1_000, vec![(vox, path)], Some(400));
        let names: Vec<_> = e.session().sources.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["Vox.Main_01-01", "Vox.Main_01-02", "Vox.Main_01-03"]);
        assert_eq!(passes(&e, vox), [vec![("Vox.Main_01-03".to_string(), 1_000, 250, 0)]]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A pass longer than one file the session can load (`limit` samples) is kept in files of
    /// its own that each fit, `<take>`, `<take>-2`, …, whose clips run end to end, so the saved
    /// session opens again with all of it.
    #[test]
    fn a_loop_take_longer_than_the_load_limit_is_kept_in_files_that_each_fit() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-limit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Audio Files")).unwrap();
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let recorded = ramp(1_200);
        let file = |name: &str, audio: &[f32], from| {
            let buf = AudioBuffer { sample_rate: 48_000, channels: vec![audio.to_vec()] };
            (dir.join("Audio Files").join(name), buf, Range::new(from, from + audio.len() as i64))
        };
        // Two recorder files, each within the limit; the pass runs across both.
        let decoded = [file("Vox_01.wav", &recorded[..600], 0), file("Vox_01-2.wav", &recorded[600..], 600)];
        let kept = [(0, Range::new(0, 1_000), 5_000)];
        let placed = place_loop_takes(e.session_mut(), vox, "Vox_01", &decoded, &kept, true, false, 400);
        assert!(placed.write_errors.is_empty(), "{:?}", placed.write_errors);
        assert_eq!(placed.loop_takes, 1, "one pass is one take, however many files it is kept in");
        let s = e.session();
        let takes: Vec<_> = s.sources.iter().map(|x| (x.name.as_str(), s.pool.get(x.id).unwrap().buffer.channels[0].clone())).collect();
        assert_eq!(takes.iter().map(|(n, _)| *n).collect::<Vec<_>>(), ["Vox_01-01", "Vox_01-01-2", "Vox_01-01-3"]);
        for ((_, audio), part) in takes.iter().zip([0..400, 400..800, 800..1_000]) {
            assert_eq!(audio.as_slice(), &recorded[part], "each file holds its part of the pass");
        }
        for src in &s.sources {
            assert!(!src.unsaved && Path::new(&src.path).is_file(), "{} is written", src.name);
        }
        let on = |name: &str, at, len| (name.to_string(), at, len, 0);
        let take = vec![on("Vox_01-01", 5_000, 400), on("Vox_01-01-2", 5_400, 400), on("Vox_01-01-3", 5_800, 200)];
        assert_eq!(passes(&e, vox), [take], "the only take is on the track's playlist");
        assert!(placed.playlists.is_empty(), "the last take gets no new playlist");
        assert_eq!(placed.clips.len(), 3);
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
        let plan = Recording { start: 0, pass: None, punch: Some(Range::new(1_500, 1_900)), rate: 48_000, takes: Vec::new(), new_playlists: false };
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
        let plan = Recording { start: 0, pass: None, punch: Some(Range::new(500, 5_000)), rate: 48_000, takes: Vec::new(), new_playlists: false };
        place_recording(&mut e, &plan, takes);
        assert_eq!(passes(&e, vox), [vec![("Vox_01".into(), 500, 500, 500)]]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A loop pass longer than a file runs on across three of them: one take holding all three
    /// parts, in order.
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
        assert_eq!(passes(&e, vox)[0], [("Vox_01-01".to_string(), 0, 800, 0)]);
        let takes = loop_takes(&e, "Vox_01");
        let expected: Vec<f32> = [(300, 0.1), (300, 0.2), (200, 0.3)].into_iter().flat_map(|(n, v)| std::iter::repeat_n(v, n)).collect();
        assert_eq!(takes, [("Vox_01-01".to_string(), expected)]);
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
        let placed = place_take(e.session_mut(), vox, std::mem::take(&mut take), 0, None, Some(Range::new(100, 500)), true, false);
        assert_eq!((placed.clips.len(), placed.load_errors), (2, Vec::<String>::new()), "the third file is outside the punch: never read");
        assert_eq!(heard(&e, vox), [vec![0.1, 0.2]]);

        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        write_take_of(&files[2], 300, 0.3);
        let take: Vec<_> = files.iter().map(measured).collect();
        std::fs::remove_file(&files[1]).unwrap();
        let placed = place_take(e.session_mut(), vox, take, 0, None, Some(Range::new(100, 800)), true, false);
        assert_eq!(placed.clips.len(), 1, "the take ends at the file that can't be decoded");
        let problems = placed.load_errors;
        assert!(problems.len() == 1 && problems[0].contains("Vox_01-2.wav"), "{problems:?}");
        assert_eq!(heard(&e, vox), [vec![0.1]]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A loop take whose file can't be decoded ends at that file, and its passes are worked out
    /// from what was decoded: a pass the decoded audio cuts short is kept past its middle, as when
    /// recording stops there, and dropped before it, rather than placed as a short take.
    #[test]
    fn a_loop_pass_cut_short_by_an_unreadable_file_keeps_the_middle_rule() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-cut-short-{}", std::process::id()));
        // Two files of 1 000 samples, the second gone once measured: 1 000 samples decode.
        // 800-sample passes: the second pass would hold 200 of its 800 (dropped). 600-sample
        // passes: the second holds 400 of its 600 (kept).
        for (pass, expected) in
            [(800, vec![("Vox_01-01".to_string(), 800)]), (600, vec![("Vox_01-01".to_string(), 600), ("Vox_01-02".to_string(), 400)])]
        {
            let _ = std::fs::remove_dir_all(&dir);
            let first = dir.join("Audio Files/Vox_01.wav");
            let files = [first.clone(), take_part(&first, 2)];
            for f in &files {
                write_take(f, 1_000);
            }
            let mut e = Engine::default();
            let vox = armed(&mut e, "Vox", "mono", "In 1");
            let take: Vec<_> = files.iter().map(|f| measure_take_file(f, 48_000).unwrap()).collect();
            std::fs::remove_file(&files[1]).unwrap();
            let placed = place_take(e.session_mut(), vox, take, 0, Some(pass), None, false, false);
            assert!(placed.load_errors.len() == 1 && placed.load_errors[0].contains("Vox_01-2.wav"), "{:?}", placed.load_errors);
            let takes: Vec<_> = loop_takes(&e, "Vox_01").into_iter().map(|(n, a)| (n, a.len())).collect();
            assert_eq!(takes, expected, "passes of {pass}");
            assert_eq!(placed.loop_takes, expected.len());
            let (last, len) = expected.last().unwrap().clone();
            assert_eq!(passes(&e, vox), [vec![(last, 0, len as i64, 0)]], "the last take goes over the loop");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The take count a loop recording reports is one per kept pass of a track, not one per file:
    /// a pass kept in several files counts once, and a track whose take could not be read doesn't
    /// lower the count of the one that placed its takes.
    #[test]
    fn a_loop_recording_counts_its_takes_by_pass() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-count-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vox_take = dir.join("Audio Files/Vox_01.wav");
        write_take(&vox_take, 1_250);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let gtr = armed(&mut e, "Gtr", "mono", "In 2");
        let plan = Recording { start: 0, pass: Some(400), punch: None, rate: 48_000, takes: vec![], new_playlists: false };
        let placed = place_recording(&mut e, &plan, vec![(vox, vox_take), (gtr, dir.join("Audio Files/Gtr_01.wav"))]);
        assert_eq!(placed.loop_takes, 3, "Vox placed three takes; Gtr's file is missing");
        assert!(placed.load_errors.len() == 1 && placed.load_errors[0].contains("Gtr_01.wav"), "{placed:?}");
        assert!(placed.write_errors.is_empty(), "{placed:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A loop take that can't be written beside the take's files is still placed, and the write
    /// failure is reported apart from a read failure.
    #[cfg(unix)]
    #[test]
    fn a_loop_take_that_cannot_be_written_is_reported_as_a_write_error() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-unwritten-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let take = dir.join("Audio Files/Vox_01.wav");
        write_take(&take, 1_250);
        let folder = dir.join("Audio Files");
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
        // (a user who writes anywhere, such as root, can't be kept from writing it)
        if std::fs::write(folder.join("probe"), b"").is_ok() {
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let plan = Recording { start: 0, pass: Some(400), punch: None, rate: 48_000, takes: vec![], new_playlists: false };
        let placed = place_recording(&mut e, &plan, vec![(vox, take)]);
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(placed.loop_takes, 3);
        assert!(placed.load_errors.is_empty(), "{placed:?}");
        assert_eq!(placed.write_errors.len(), 3, "{placed:?}");
        assert!(e.session().sources.iter().all(|x| x.unsaved), "each take waits for a save to write it");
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
        let plan =
            Recording { start: 1_000, pass: None, punch: Some(Range::new(5_000, 9_000)), rate: 48_000, takes: Vec::new(), new_playlists: false };
        place_recording(&mut e, &plan, vec![(vox, path.clone())]);
        assert!(last_take(&e).1, "a punched take plays from its file too");
        assert_eq!(passes(&e, vox), [vec![("Vox_01".into(), 5_000, 4_000, 4_000)]]);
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
        let plan = Recording { start: 0, pass: None, punch: Some(Range::new(5_000, 9_000)), rate: 48_000, takes: Vec::new(), new_playlists: false };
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

    /// A loop take long enough to stream plays from its own file once it is placed with the
    /// transport stopped, and sounds as the same take held in memory; a shorter take of the same
    /// recording, and every take placed while the transport runs on, is held in memory.
    #[test]
    fn a_long_loop_take_plays_from_its_file_once_stopped() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-take-stream-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Audio Files/Vox_01.wav");
        // Two passes of 8,000 and a last one of 4,500, past its middle.
        write_take(&path, 20_500);
        let _threshold = super::super::session::StreamThreshold::set(5_000);
        let mut heard = Vec::new();
        for playing in [false, true] {
            let mut e = Engine::default();
            let vox = armed(&mut e, "Vox", "mono", "In 1");
            e.transport.playing = playing;
            assert_eq!(add_recording(&mut e, 0, vec![(vox, path.clone())], Some(8_000)).len(), 1);
            let s = e.session();
            let takes: Vec<_> =
                s.sources.iter().map(|x| (x.name.as_str(), soundcraft_mix::streamed(s.pool.get(x.id).unwrap()).is_some(), x.frames)).collect();
            let stopped = !playing;
            assert_eq!(takes, [("Vox_01-01", stopped, 8_000), ("Vox_01-02", stopped, 8_000), ("Vox_01-03", false, 4_500)], "playing: {playing}");
            for src in &s.sources {
                assert!(!src.unsaved && Path::new(&src.path).is_file() && Path::new(&src.path) != path, "{} is a file of its own", src.name);
            }
            // The first take, on a playlist of its own, as the track would play it.
            e.execute("edit.undo", &json!({})).unwrap();
            let plan = Recording { start: 0, pass: Some(8_000), punch: None, rate: 48_000, takes: vec![], new_playlists: true };
            place_recording(&mut e, &plan, vec![(vox, path.clone())]);
            e.session_mut().track_mut(vox).unwrap().active_playlist = 1;
            assert_eq!(passes(&e, vox)[1], [("Vox_01-01".to_string(), 0, 8_000, 0)]);
            heard.push(soundcraft_mix::render_range(e.session(), Range::new(0, 8_000), 1_024));
        }
        assert!(heard[0][0].iter().any(|v| v.abs() > 0.1), "the take sounds");
        assert_eq!(heard[0], heard[1], "a streamed take sounds as one held in memory");
        let _ = std::fs::remove_dir_all(&dir);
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
        let plan =
            Recording { start: 700, pass: Some(400), punch: Some(Range::new(1_000, 1_400)), rate: 48_000, takes: vec![], new_playlists: false };
        assert!(place_recording(&mut e, &plan, vec![(vox, take.clone())]).clips.is_empty());
        assert!(e.session().sources.is_empty(), "the take is not in the Clips list");
        assert_eq!(e.undo_label().map(str::to_string), undo_before, "nothing to undo");
        assert!(take.exists(), "placing alone leaves the file");
        assert!(finish_recording(&mut e, &plan, vec![(vox, take.clone())]).clips.is_empty());
        assert!(!take.exists(), "the discarded take's file is removed");
        // A kept loop take keeps the recorder's file beside its numbered takes.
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
        let plan =
            Recording { start: 700, pass: Some(400), punch: Some(Range::new(1_000, 1_400)), rate: 48_000, takes: vec![], new_playlists: false };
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
        let clips = |len| recording_clips(700, len, Some(400), selection);
        assert!(clips(499).is_empty(), "an early stop on the first pass places no clip");
        assert!(clips(500).is_empty(), "at the midpoint no majority was recorded");
        assert_eq!(clips(501), vec![(0, 300, 1_000, 201)]);
        let full = vec![(0, 300, 1_000, 400), (1, 700, 1_000, 400), (2, 1_100, 1_000, 400)];
        assert_eq!(clips(1_700), full);
        let mut with_tail = full;
        with_tail.push((3, 1_500, 1_000, 201));
        assert_eq!(clips(1_701), with_tail);
        assert_eq!(live_span(700, Some(400), selection, 200), None);
        assert_eq!(live_span(700, Some(400), selection, 310), Some((700, Range::new(1_000, 1_010))));
        assert_eq!(live_span(700, Some(400), selection, 700), None);
        assert_eq!(live_span(700, Some(400), selection, 730), Some((300, Range::new(1_000, 1_030))));
    }
}
