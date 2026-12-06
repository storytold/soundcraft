use super::import::{MAX_IMPORT_SAMPLES, add_source};
#[cfg(test)]
use super::session::{save_copy, save_session};
use super::{AudioBuffer, Clip, Engine, EngineError, FileFormat, OsStr, Path, PathBuf, Range, Samples, Session, TrackId, read_file};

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
    /// Loop recording also copies each take to a new playlist of its track (Preferences ›
    /// Operation › Create New Playlists when Loop Recording, as it was when recording started).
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

/// What [`place_recording`] placed: the clips, and what went wrong reading or decoding a take
/// file, or writing a loop take beside it (each also goes to the engine's messages). A take whose
/// file failed to read ends at that file; a loop take that could not be written is still placed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PlacedRecording {
    pub clips: Vec<soundcraft_model::ClipId>,
    pub load_errors: Vec<String>,
}

/// Place recorded take files as `plan` says, as one undo step ("Record"). A recording that places
/// no clip (a loop take stopped before the middle of its first pass, or one whose file could not
/// be read) adds no step.
pub fn place_recording(e: &mut Engine, plan: &Recording, takes: Vec<(TrackId, PathBuf)>) -> PlacedRecording {
    add_recording_in(e, plan.start, takes, plan.pass, plan.punch, plan.new_playlists)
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
    add_recording_in(e, start, takes, pass, None, false).clips
}

/// [`add_recording`] with an optional selection: a punch cuts each clip to it, so the material
/// around the punch isn't overwritten; a loop's passes start at it, after any pre-roll.
fn add_recording_in(
    e: &mut Engine,
    start: Samples,
    takes: Vec<(TrackId, PathBuf)>,
    pass: Option<Samples>,
    punch: Option<Range>,
    new_playlists: bool,
) -> PlacedRecording {
    let before = e.session_arc();
    let hz = e.session().sample_rate.hz();
    let mut tracks: Vec<(TrackId, Vec<PathBuf>)> = Vec::new();
    for (tid, path) in takes {
        match tracks.iter_mut().find(|(t, _)| *t == tid) {
            Some((_, files)) => files.push(path),
            None => tracks.push((tid, vec![path])),
        }
    }
    // Without a loop or a punch every file is placed whole, so each is decoded once, here. With
    // one, each file's length is parsed from its header first (the file is read, not decoded); a
    // file is decoded once the take is laid out and it holds a kept span, one file at a time, so
    // a punch on a take of several files decodes no more than the files it keeps.
    let every_file_placed = pass.is_none() && punch.is_none();
    let mut out = PlacedRecording::default();
    for (tid, paths) in tracks {
        let mut files = Vec::new();
        for path in paths {
            let read = if every_file_placed { read_take_file(&path, hz) } else { measure_take_file(&path, hz) };
            // Where the files after an unreadable one go depends on its length: the take ends there.
            match read {
                Ok(file) => files.push(file),
                Err(err) => {
                    out.load_errors.push(err.to_string());
                    break;
                }
            }
        }
        let (clips, problems) = place_take(e.session_mut(), tid, files, start, pass, punch, new_playlists);
        out.load_errors.extend(problems);
        out.clips.extend(clips);
    }
    for problem in &out.load_errors {
        e.message(problem.clone());
    }
    if !out.clips.is_empty() {
        e.push_undo("Record", before);
    }
    out
}

/// One file of a take: its length at the session's rate (`hz`), whether it is recorded at
/// another rate, and its audio at the session's rate once read.
struct TakeFile {
    path: PathBuf,
    len: Samples,
    resampled: bool,
    audio: Option<AudioBuffer>,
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

/// A take file read and decoded, at the session's rate `hz`.
fn read_take_file(path: &Path, hz: u32) -> Result<TakeFile, EngineError> {
    let (buf, resampled) = decode_take(path, hz)?;
    let len = i64::try_from(buf.frames()).unwrap_or(0);
    Ok(TakeFile { path: path.to_path_buf(), len, resampled, audio: Some(buf) })
}

/// A take file's length at the session's rate `hz`, parsed from its header, without decoding it.
fn measure_take_file(path: &Path, hz: u32) -> Result<TakeFile, EngineError> {
    let bytes = read_file(path)?;
    let info = craft_audio::probe(&bytes, None).map_err(|err| EngineError::Io(format!("{}: {err}", path.display())))?;
    let resampled = info.sample_rate != hz && info.sample_rate > 0;
    let frames = usize::try_from(info.frames).unwrap_or(usize::MAX);
    let len = if resampled { soundcraft_dsp::offline::resampled_len(frames, info.sample_rate, hz) } else { frames };
    Ok(TakeFile { path: path.to_path_buf(), len: i64::try_from(len).unwrap_or(i64::MAX), resampled, audio: None })
}

/// Place one track's take, from its files in order, as [`add_recording_in`] says. A file that
/// holds a kept span and isn't decoded yet is decoded now; one that can't be ends the take there,
/// as an unreadable file does, and what went wrong is returned beside the clips.
fn place_take(
    s: &mut Session,
    tid: TrackId,
    files: Vec<TakeFile>,
    start: Samples,
    pass: Option<Samples>,
    punch: Option<Range>,
    new_playlists: bool,
) -> (Vec<soundcraft_model::ClipId>, Vec<String>) {
    let mut problems = Vec::new();
    if s.track(tid).is_none() {
        return (Vec::new(), problems);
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
    let kept_passes: Vec<_> = recording_clips(start, len, pass, punch)
        .into_iter()
        .map(|(index, offset, clip_start, clip_len)| (index, Range::new(offset, offset.saturating_add(clip_len)), clip_start))
        .collect();
    // Loop takes are named after the take's first file, even one that holds only pre-roll.
    let stem = files.first().and_then(|(f, _)| f.path.file_stem()).and_then(OsStr::to_str).unwrap_or("Take").to_string();
    // A loop take stopped before the middle of its first pass keeps nothing: Pro Tools discards
    // it (Reference Guide p.800), and its file is not registered.
    let mut decoded = Vec::new();
    for (file, span) in files {
        if !kept_passes.iter().any(|(_, kept, _)| kept.intersect(&span).is_some()) {
            continue;
        }
        let read = match file.audio {
            Some(buf) => Ok(buf),
            None => decode_take(&file.path, hz).map(|(buf, _)| buf),
        };
        let buf = match read {
            Ok(buf) => buf,
            Err(err) => {
                problems.push(err.to_string());
                break;
            }
        };
        // (its clips stay within what it holds, should the header have said more)
        let span = Range::new(span.start, span.start.saturating_add(i64::try_from(buf.frames()).unwrap_or(0).min(span.len())));
        decoded.push((file.path, file.resampled, buf, span));
    }
    if pass.is_some() {
        let (clips, write_errors) = place_loop_takes(s, tid, &stem, &decoded, &kept_passes, new_playlists, MAX_IMPORT_SAMPLES);
        problems.extend(write_errors);
        return (clips, problems);
    }
    let mut sources = Vec::new();
    for (path, resampled, buf, span) in decoded {
        let name = path.file_stem().and_then(OsStr::to_str).unwrap_or("Take").to_string();
        let src = add_source(s, &name, buf, Some(&path.to_string_lossy()), FileFormat::Wav);
        if let Some(x) = s.sources.last_mut() {
            x.unsaved = resampled;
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
    (out, problems)
}

/// Place a loop recording's passes (`kept`: pass index, span of the take, timeline start) from the
/// take's decoded files, as takes (Pro Tools Reference Guide p.800–801). Each pass becomes a take
/// of its own in the Clip List, named after the take's first file (`stem`) and numbered in order
/// (`Vox_01-01`, `Vox_01-02`, …), holding that pass's audio; the take's files on disk keep all of
/// it, pre-roll included. The last take goes on the track's active playlist, over the loop range,
/// among the rest of the track's material, and that playlist stays active. With `new_playlists`,
/// each take is also copied to a new playlist of its own. The session has no Clip List entry for a
/// clip on no playlist, so each take is its own audio file, `<name>.wav` beside the take's files.
/// A take longer than one file the session can load again (`limit` samples, frames × channels)
/// goes on in more, `<name>-2.wav`, `<name>-3.wav`, …, as the recorder's files do
/// ([`take_part`]), and its clips run end to end.
/// Returns the clips placed, and what went wrong writing a take's files.
fn place_loop_takes(
    s: &mut Session,
    tid: TrackId,
    stem: &str,
    decoded: &[(PathBuf, bool, AudioBuffer, Range)],
    kept: &[(Samples, Range, Samples)],
    new_playlists: bool,
    limit: usize,
) -> (Vec<soundcraft_model::ClipId>, Vec<String>) {
    let mut problems = Vec::new();
    let hz = s.sample_rate.hz();
    let channels = decoded.first().map_or(0, |(_, _, buf, _)| usize::from(buf.num_channels()));
    let dir = decoded.first().and_then(|(path, ..)| path.parent());
    let mut takes = Vec::new();
    for (_, pass, at) in kept {
        let mut audio = vec![Vec::new(); channels];
        let mut end = pass.start;
        for (_, _, buf, span) in decoded {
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
            // Registered by its file name: `add_source` keeps the name's stem, which for a bare name
            // would end at a period in the track's name (`Vox.Main_01-01` would become `Vox`).
            let src = add_source(s, &format!("{name}.wav"), buf, stored.as_deref(), FileFormat::Wav);
            if stored.is_some()
                && let Some(x) = s.sources.last_mut()
            {
                x.unsaved = false;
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
    if new_playlists {
        for files in &takes {
            let Some(t) = s.track(tid) else { break };
            let mut playlist = soundcraft_model::Playlist::new(format!("{}.{:02}", t.name, t.playlists.len() + 1));
            for (src, name, at, len) in files {
                let cid = s.new_clip_id();
                playlist.clips.push(Clip::audio(cid, name.as_str(), *src, 0, *at, *len));
                out.push(cid);
            }
            if let Some(t) = s.track_mut(tid) {
                t.playlists.push(playlist);
            }
        }
    }
    (out, problems)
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
        let plan = plan_takes(&e, &dir, 4);
        assert_eq!(plan, vec![(vox, vec![1], dir.join("Audio Files/Vox_02.wav")), (gtr, vec![2, 3], dir.join("Audio Files/Gtr_01.wav"))]);
        assert_eq!(plan_takes(&e, &dir, 2)[1].1, vec![0, 1]);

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
        write_take(&take, 1_550);
        let plan = Recording { start: 700, pass: Some(400), punch: Some(Range::new(1_000, 1_400)), rate: 48_000, takes: vec![], new_playlists };
        place_recording(&mut e, &plan, vec![(vox, take)]);
        (e, vox, ramp(1_550), dir)
    }

    /// Pro Tools Reference Guide p.800–801: after loop recording the most recent take is in the
    /// active playlist, which keeps the rest of the track; the other takes stay in the Clip List,
    /// numbered sequentially, each holding its own pass.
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
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(passes(&e, vox), [vec![("Base".to_string(), 0, 3_000, 0)]], "one undo restores the playlist");
        assert!(loop_takes(&e, "Vox_01").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With Create New Playlists when Loop Recording on (p.801), each take is also copied to a
    /// new playlist of its own; the playlist that was active keeps the last take and stays active.
    #[test]
    fn loop_takes_are_also_copied_to_new_playlists_when_asked() {
        let (mut e, vox, _, dir) = loop_over_material(true);
        let (main, _, _, main_dir) = loop_over_material(false);
        let t = e.session().track(vox).unwrap();
        assert_eq!(t.active_playlist, 0, "the main playlist stays active");
        let all = passes(&e, vox);
        assert_eq!(all[0], passes(&main, vox)[0], "the main playlist is as with the preference off");
        let copies: Vec<_> = all[1..].iter().map(|p| p.iter().map(|c| (c.0.as_str(), c.1, c.2)).collect::<Vec<_>>()).collect();
        assert_eq!(copies, [[("Vox_01-01", 1_000, 400)], [("Vox_01-02", 1_000, 400)], [("Vox_01-03", 1_000, 400)]]);
        let names: std::collections::BTreeSet<_> = t.playlists.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names.len(), 4, "each playlist has a name of its own");
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(e.session().track(vox).unwrap().playlists.len(), 1, "one undo removes the new playlists");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&main_dir);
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
            (dir.join("Audio Files").join(name), false, buf, Range::new(from, from + audio.len() as i64))
        };
        // Two recorder files, each within the limit; the pass runs across both.
        let decoded = [file("Vox_01.wav", &recorded[..600], 0), file("Vox_01-2.wav", &recorded[600..], 600)];
        let kept = [(0, Range::new(0, 1_000), 5_000)];
        let (clips, problems) = place_loop_takes(e.session_mut(), vox, "Vox_01", &decoded, &kept, true, 400);
        assert!(problems.is_empty(), "{problems:?}");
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
        assert_eq!(passes(&e, vox), [take.clone(), take], "the track's playlist and the take's own one");
        assert_eq!(clips.len(), 6);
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
        let (clips, problems) = place_take(e.session_mut(), vox, std::mem::take(&mut take), 0, None, Some(Range::new(100, 500)), false);
        assert_eq!((clips.len(), problems), (2, Vec::<String>::new()), "the third file is outside the punch: never read");
        assert_eq!(heard(&e, vox), [vec![0.1, 0.2]]);

        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        write_take_of(&files[2], 300, 0.3);
        let take: Vec<_> = files.iter().map(measured).collect();
        std::fs::remove_file(&files[1]).unwrap();
        let (clips, problems) = place_take(e.session_mut(), vox, take, 0, None, Some(Range::new(100, 800)), false);
        assert_eq!(clips.len(), 1, "the take ends at the file that can't be decoded");
        assert!(problems.len() == 1 && problems[0].contains("Vox_01-2.wav"), "{problems:?}");
        assert_eq!(heard(&e, vox), [vec![0.1]]);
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
        // Pro Tools Reference Guide p.800: "If you stop recording before you reach the midpoint of
        // the loop, Pro Tools discards that take."
        let dir = std::env::temp_dir().join(format!("soundcraft-short-loop-{}", std::process::id()));
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let undo_before = e.undo_label().map(str::to_string);
        let take = dir.join("Audio Files/Short Loop.wav");
        write_take(&take, 499);
        let plan =
            Recording { start: 700, pass: Some(400), punch: Some(Range::new(1_000, 1_400)), rate: 48_000, takes: vec![], new_playlists: false };
        assert!(place_recording(&mut e, &plan, vec![(vox, take)]).clips.is_empty());
        assert!(e.session().sources.is_empty(), "the take is not in the Clips list");
        assert_eq!(e.undo_label().map(str::to_string), undo_before, "nothing to undo");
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
