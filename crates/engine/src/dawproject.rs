//! DAWproject import: opens the ZIP file, has `soundcraft-interchange` read its song, reads the audio the
//! song uses and adds the tracks to the session as one undoable edit. What the file has that doesn't come
//! along is named in the report.
use crate::{Engine, EngineError, Result};
use craft_zip::{SeekableArchive, SeekableLimits};
use serde_json::{Value, json};
use soundcraft_dsp::offline::SrcQuality;
use soundcraft_interchange::dawproject::{Song, SongClip, SongFile, SongOutput, SongTrack, SongTrackKind, add_lines, fade_line, read};
use soundcraft_model::{
    ChannelFormat, Clip, ClipId, Fade, FadeShape, FileFormat, MAX_COMMENT_CHARS, MAX_NAME_CHARS, MarkerKind, Route, Session, SourceAudio, SourceId,
    Track, TrackId, TrackKind, truncate_chars,
};
use soundcraft_time::{MAX_POSITION, SampleRate};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

/// The largest `project.xml` read.
const MAX_SONG_BYTES: u64 = 256 << 20;
/// The largest audio file read out of the project, or beside it.
const MAX_AUDIO_BYTES: u64 = 2 << 30;
/// Each audio file is read twice, for its header and for its audio: 8 GiB of them fit.
const LIMITS: SeekableLimits = SeekableLimits { max_entries: 100_000, max_metadata_bytes: 64 << 20, max_total_bytes: 16 << 30 };
/// Clip gain and faders in dB, as the session holds them.
const GAIN_DB: (f32, f32) = (-144.0, 36.0);
/// How often a clip may be compared with one it lies over, all together: far more than any song asks.
const MAX_OVERLAPS: usize = 10_000_000;
/// The most clips a track may come to have: a clip over another can leave two parts of it.
const MAX_PARTS: usize = 200_000;
const FADER_DB: (f32, f32) = (-144.0, 12.0);

fn bad(message: impl Into<String>) -> EngineError {
    EngineError::Io(message.into())
}

fn stop() -> EngineError {
    bad("the import was stopped")
}

/// An opened project file and the song in it.
struct Project {
    archive: SeekableArchive<crate::io::CheckedFile>,
    /// The folder it is in, for the audio files it keeps beside it.
    folder: PathBuf,
    name: String,
    song: Song,
}

/// What reading a file's header tells.
#[derive(Clone, Copy)]
struct Found {
    rate: u32,
    channels: u16,
    frames: u64,
}

impl Project {
    fn open(path: &str) -> Result<Self> {
        let (file, folder) = crate::io::open_checked(path)?;
        let mut archive = SeekableArchive::open(file, LIMITS).map_err(|e| bad(format!("not a DAWproject file: {e}")))?;
        let xml = archive
            .read("project.xml", MAX_SONG_BYTES)
            .map_err(|e| bad(format!("project.xml can't be read: {e}")))?
            .ok_or_else(|| bad("not a DAWproject file: it has no project.xml"))?;
        let song = read(&xml).map_err(|e| bad(e.to_string()))?;
        let name = Path::new(path).file_stem().map_or_else(|| "DAWproject".into(), |n| n.to_string_lossy().into_owned());
        Ok(Self { archive, folder, name, song })
    }

    /// The bytes of an audio file the song uses, or why it can't be read.
    fn bytes(&mut self, file: &SongFile) -> std::result::Result<Vec<u8>, String> {
        if !file.external {
            return match self.archive.read(&file.path, MAX_AUDIO_BYTES) {
                Ok(Some(bytes)) => Ok(bytes),
                Ok(None) => Err("not in the project file".into()),
                Err(e) => Err(e.to_string()),
            };
        }
        // Beside the project, or at an absolute path. The file names it, so a network or device path is refused.
        let path = self.folder.join(&file.path);
        crate::file_access::refuse_network_and_device(Path::new(&file.path))?;
        // Checked first: whether a file is there is not told of a folder that may not be read.
        crate::file_access::check_read(&path)?;
        if !crate::io::is_there(&path) {
            return Err("file not found".into());
        }
        crate::io::read_interchange_file(&path, MAX_AUDIO_BYTES).map_err(|e| e.to_string())
    }

    /// Whether an audio file beside the project, which was read, is not in its folder: the file can name any.
    fn is_outside(&self, file: &SongFile) -> bool {
        let real = |path: &Path| crate::io::canonical_path(path).ok();
        // Opened by its name alone, the project is in the current folder.
        let folder = if self.folder.as_os_str().is_empty() { Path::new(".") } else { &self.folder };
        real(folder).zip(real(&folder.join(&file.path))).is_none_or(|(folder, path)| !path.starts_with(folder))
    }

    /// Looks at each audio file these tracks use, in the order of the song. Those that can't be read are named in `notes`.
    fn look(&mut self, tracks: &[usize], notes: &mut Notes, stopped: &dyn Fn() -> bool) -> Result<HashMap<SongFile, Found>> {
        let mut seen = HashSet::new();
        let mut found = HashMap::new();
        for file in files(&self.song, tracks) {
            if !seen.insert(file.clone()) {
                continue;
            }
            if stopped() {
                return Err(stop());
            }
            let info = self.bytes(&file).and_then(|bytes| craft_audio::probe(&bytes, extension(&file).as_deref()).map_err(|e| e.to_string()));
            match info {
                Ok(i) if i.frames > 0 && i.channels > 0 && i.sample_rate > 0 => {
                    if file.external && self.is_outside(&file) {
                        notes.add(OUTSIDE, &*file.path);
                    }
                    found.insert(file, Found { rate: i.sample_rate, channels: i.channels, frames: i.frames });
                }
                Ok(_) => notes.add(MISSING, format!("{} (no audio)", file.path)),
                Err(why) => notes.add(MISSING, format!("{} ({why})", file.path)),
            }
        }
        Ok(found)
    }
}

/// The warning about audio files that are missing or damaged, which goes on with their names.
pub const MISSING: &str = "Audio files that can't be read, with their clips";

/// The warning about audio files the project names elsewhere on this computer, so nobody passes one on unawares.
const OUTSIDE: &str = "Audio files from outside the project's folder, copied in";

/// The files the clips of these tracks play, in order, each as often as it is used.
fn files(song: &Song, tracks: &[usize]) -> Vec<SongFile> {
    tracks.iter().filter_map(|i| song.tracks.get(*i)).flat_map(|t| t.clips.iter().map(|c| c.file.clone())).collect()
}

fn extension(file: &SongFile) -> Option<String> {
    Path::new(&file.path).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase)
}

/// What an import leaves out or changes: each kind once, with the names it goes for.
#[derive(Default)]
struct Notes(BTreeMap<&'static str, Names>);

#[derive(Default)]
struct Names {
    /// The first [`NAMED`] of them, as met.
    first: Vec<String>,
    seen: HashSet<String>,
}

/// How many names a line shows.
const NAMED: usize = 20;

impl Notes {
    fn add(&mut self, what: &'static str, name: impl Into<String>) {
        let (names, name) = (self.0.entry(what).or_default(), name.into());
        if name.is_empty() || names.seen.contains(&name) {
            return;
        }
        if names.first.len() < NAMED {
            names.first.push(name.clone());
        }
        names.seen.insert(name);
    }

    fn lines(self) -> Vec<String> {
        let line = |(what, names): (&str, Names)| {
            let more = names.seen.len().saturating_sub(names.first.len());
            let shown = names.first.join(", ");
            match (shown.is_empty(), more) {
                (true, _) => what.to_owned(),
                (_, 0) => format!("{what}: {shown}"),
                _ => format!("{what}: {shown} and {more} more"),
            }
        };
        self.0.into_iter().map(line).collect()
    }
}

/// The sample rate for a new session: the one most of the files have.
fn song_rate(found: &HashMap<SongFile, Found>) -> Option<SampleRate> {
    let mut counts = BTreeMap::new();
    for f in found.values() {
        *counts.entry(f.rate).or_insert(0usize) += 1;
    }
    counts.into_iter().filter_map(|(rate, n)| SampleRate::new(rate).ok().map(|r| (n, rate, r))).max_by_key(|(n, rate, _)| (*n, *rate)).map(|x| x.2)
}

/// `file.preview_dawproject`: what an import would bring in. Changes nothing.
pub fn preview(engine: &Engine, path: &str) -> Result<Value> {
    let mut project = Project::open(path)?;
    let all: Vec<usize> = (0..project.song.tracks.len()).collect();
    let mut notes = Notes::default();
    let found = project.look(&all, &mut notes, &|| false)?;
    let song = &project.song;
    let own = engine.session();
    let rate = if crate::aaf::is_empty(own) { song_rate(&found).unwrap_or(own.sample_rate) } else { own.sample_rate };
    let tracks: Vec<_> = song
        .tracks
        .iter()
        .enumerate()
        .map(|(index, t)| {
            let kind = match t.kind {
                SongTrackKind::Audio => "audio",
                SongTrackKind::Folder => "folder",
                SongTrackKind::Master => "master",
            };
            json!({"index": index, "name": t.name, "kind": kind, "folder": t.folder, "clips": t.clips.len()})
        })
        .collect();
    let mut warnings = song.left_out.clone();
    warnings.extend(notes.lines());
    let tempos: Vec<_> = song.tempo.tempos().iter().map(|t| t.bpm).collect();
    Ok(json!({"name": project.name, "application": song.application, "sample_rate": rate.hz(), "tempo": tempos.first(),
        "tempo_changes": tempos.len().saturating_sub(1), "markers": song.markers.len(), "files": found.len(), "tracks": tracks, "warnings": warnings}))
}

/// The tracks to import: those listed in `selected`, or all of them.
fn chosen(params: &Value, count: usize) -> Result<Vec<usize>> {
    let Some(list) = params.get("selected") else { return Ok((0..count).collect()) };
    let list = list.as_array().ok_or_else(|| bad("`selected` must be a list of track indices"))?;
    let mut picked = Vec::new();
    for v in list {
        let i = v.as_u64().and_then(|n| usize::try_from(n).ok()).filter(|n| *n < count).ok_or_else(|| bad("invalid source track index"))?;
        picked.push(i);
    }
    picked.sort_unstable();
    picked.dedup();
    if picked.is_empty() {
        return Err(bad("select at least one source track"));
    }
    Ok(picked)
}

/// The session an import goes into, as far as reading the song's audio depends on it.
#[derive(Clone, Copy, PartialEq)]
pub struct Target {
    rate: SampleRate,
    /// Nothing is in it yet, so it takes the song's sample rate, tempo, main fader and solos.
    empty: bool,
    quality: SrcQuality,
    /// How many samples it can still hold in memory.
    room: u64,
}

impl Target {
    pub fn of(engine: &Engine) -> Self {
        let s = engine.session();
        Self { rate: s.sample_rate, empty: crate::aaf::is_empty(s), quality: engine.src_quality(), room: crate::io::remaining_decoded_audio(s) }
    }
}

type Audio = (SongFile, FileFormat, Arc<SourceAudio>);

/// A song with its audio, read by [`DawprojectRead::new`] and not in the session yet.
pub struct DawprojectRead {
    params: Value,
    target: Target,
    name: String,
    song: Song,
    picked: Vec<usize>,
    /// The sample rate the audio is at.
    rate: SampleRate,
    audio: Vec<Audio>,
    notes: Notes,
}

impl DawprojectRead {
    /// Reads the song and its audio with the parameters of `file.import_dawproject`. An app runs it off the UI thread and gives
    /// the result to [`Engine::offer_dawproject`]. It gives up, with an error, soon after `stopped` says to.
    pub fn new(target: Target, params: &Value, stopped: &dyn Fn() -> bool) -> Result<Self> {
        let path = params.get("path").and_then(Value::as_str).ok_or_else(|| bad("`path` required"))?;
        let mut project = Project::open(path)?;
        let picked = chosen(params, project.song.tracks.len())?;
        let mut notes = Notes::default();
        let found = project.look(&picked, &mut notes, stopped)?;
        let rate = if target.empty { song_rate(&found).unwrap_or(target.rate) } else { target.rate };
        let audio = read_audio(&mut project, &picked, &found, (rate, target.quality, target.room), &mut notes, stopped)?;
        let Project { name, song, .. } = project;
        Ok(Self { params: params.clone(), target, name, song, picked, rate, audio, notes })
    }

    /// Whether it was read for a session like the one that is open now.
    pub fn fits(&self, engine: &Engine) -> bool {
        self.target == Target::of(engine)
    }
}

/// Gives a copy of the session with the song's tracks, and a report. The session itself doesn't change, so an import that
/// fails halfway leaves nothing behind. A song that [`DawprojectRead::new`] read for the same parameters and a session like this
/// one is taken from `offered`; otherwise it is read here.
pub fn import_into(engine: &Engine, params: &Value, offered: Option<DawprojectRead>) -> Result<(Session, Value)> {
    let with_markers = params.get("markers").map_or(Ok(true), |v| v.as_bool().ok_or_else(|| bad("`markers` must be true or false")))?;
    let read = match offered.filter(|read| read.params == *params && read.fits(engine)) {
        Some(read) => read,
        None => DawprojectRead::new(Target::of(engine), params, &|| false)?,
    };
    let DawprojectRead { name, song, picked, rate, audio, mut notes, target: Target { empty: new_session, .. }, .. } = read;
    let mut target = engine.session().clone();
    if new_session {
        target.sample_rate = rate;
        target.tempo = song.tempo.clone();
        if target.name == "Untitled" {
            target.name = name;
            truncate_chars(&mut target.name, MAX_NAME_CHARS);
        }
    } else if target.tempo != song.tempo {
        notes.add("The session keeps its own tempo: the clips are at their places in time", "");
    }
    let mut sources = HashMap::new();
    for (file, format, audio) in audio {
        let name = file.path.rsplit(['/', '\\']).next().unwrap_or(&file.path);
        let (frames, channels) = (audio.buffer.frames() as u64, audio.buffer.channels.len());
        let id = crate::io::add_source_audio(&mut target, name, audio, None, format);
        sources.insert(file, Played { id, frames, channels });
    }
    let wide = sources.values().any(|s| s.channels > 2);
    let mut add = Adding { song: &song, sources, session: target, new_session, ids: HashMap::new(), ways: HashMap::new(), wide, overlaps: 0, notes };
    for index in &picked {
        add.track(*index)?;
    }
    for index in &picked {
        add.output(*index);
    }
    if with_markers {
        add.markers();
    }
    let Adding { session, ids, sources, notes, .. } = add;
    let tracks: Vec<TrackId> = picked.iter().filter_map(|i| ids.get(i).copied()).collect();
    let clips = session.tracks.iter().filter(|t| tracks.contains(&t.id)).map(|t| t.clips().len()).sum::<usize>();
    let mut warnings = song.left_out.clone();
    warnings.extend(notes.lines());
    let markers = if with_markers { song.markers.len() } else { 0 };
    let report = json!({"tracks": tracks, "clips": clips, "sources": sources.len(), "markers": markers,
        "sample_rate": session.sample_rate.hz(), "application": song.application, "warnings": warnings});
    Ok((session, report))
}

/// Reads the found files, at the sample rate and conversion quality given, for a session with this much room left. One that can't be read after all is named in `notes`.
fn read_audio(
    project: &mut Project,
    picked: &[usize],
    found: &HashMap<SongFile, Found>,
    (rate, quality, room): (SampleRate, SrcQuality, u64),
    notes: &mut Notes,
    stopped: &dyn Fn() -> bool,
) -> Result<Vec<Audio>> {
    let rate = rate.hz();
    let mut held = 0u64;
    let too_much = || bad("the song's audio is too large to hold in memory, with what the session holds already");
    for f in found.values() {
        let samples = (u128::from(f.frames) * u128::from(rate)).div_ceil(u128::from(f.rate)) * u128::from(f.channels);
        held = held.saturating_add(u64::try_from(samples).unwrap_or(u64::MAX));
    }
    if held > room {
        return Err(too_much());
    }
    // Counted again as it comes in: a file beside the project can have grown since.
    let mut held = 0u64;
    let (mut audio, mut read) = (Vec::new(), HashSet::new());
    for file in files(&project.song, picked) {
        let Some(f) = found.get(&file).filter(|_| read.insert(file.clone())) else { continue };
        if stopped() {
            return Err(stop());
        }
        // The decoder counts at the file's own rate: a higher one than the session's gives fewer samples to hold.
        let left = u128::from(room - held) * u128::from(f.rate.max(rate)) / u128::from(rate);
        let limit = crate::io::limit_within(u64::try_from(left).unwrap_or(u64::MAX), crate::io::MAX_IMPORT_SAMPLES, "");
        let decoded = project
            .bytes(&file)
            .and_then(|bytes| crate::io::decode_import_bytes(&file.path, &bytes, rate, quality, limit).map_err(|e| e.to_string()));
        let (info, decoded) = match decoded {
            Ok((info, _)) if (info.sample_rate, info.channels) != (f.rate, f.channels) => {
                notes.add(MISSING, format!("{} (it changed while it was read)", file.path));
                continue;
            }
            Ok(read) => read,
            Err(why) => {
                notes.add(MISSING, format!("{} ({why})", file.path));
                continue;
            }
        };
        held += decoded.buffer.channels.iter().map(|c| c.len() as u64).sum::<u64>();
        if held > room {
            return Err(too_much());
        }
        if info.damaged > 0 {
            notes.add("Damaged audio files, silent where the audio is lost", &*file.path);
        }
        if f.rate != rate {
            notes.add("Converted to the session's sample rate", format!("{} from {} Hz", file.path, f.rate));
        }
        audio.push((file, FileFormat::of(&info), decoded));
    }
    Ok(audio)
}

/// An audio file of the song that is in the session now.
#[derive(Clone, Copy)]
struct Played {
    id: SourceId,
    frames: u64,
    channels: usize,
}

struct Adding<'a> {
    song: &'a Song,
    sources: HashMap<SongFile, Played>,
    session: Session,
    /// The session was empty, so it takes the song's main fader and solos.
    new_session: bool,
    /// The tracks made so far, by their place in the song.
    ids: HashMap<usize, TrackId>,
    /// The bus that a channel sent to this track of the song ends up in; none for the main mix.
    ways: HashMap<usize, Option<Route>>,
    /// Whether a file it plays has more than two channels.
    wide: bool,
    /// See [`MAX_OVERLAPS`].
    overlaps: usize,
    notes: Notes,
}

impl Adding<'_> {
    fn track(&mut self, index: usize) -> Result<()> {
        let Some(t) = self.song.tracks.get(index) else { return Ok(()) };
        if t.kind == SongTrackKind::Master && !self.new_session {
            self.notes.add("Left out: The main fader, as the session has its own", &*t.name);
            return Ok(());
        }
        let kind = match t.kind {
            SongTrackKind::Audio => TrackKind::Audio,
            SongTrackKind::Master => TrackKind::Master,
            SongTrackKind::Folder if t.mixes => TrackKind::Folder,
            SongTrackKind::Folder => TrackKind::BasicFolder,
        };
        let format = self.format(t);
        let mut name = t.name.clone();
        truncate_chars(&mut name, MAX_NAME_CHARS - 8);
        let clips = self.clips(t)?;
        let parent = self.parent(t);
        let s = &mut self.session;
        let id = s.add_track(kind, format, Some(&name));
        self.ids.insert(index, id);
        let input = (kind == TrackKind::Folder).then(|| {
            let bus = crate::cmd::unique_folder_bus_name(s, &format!("{name} Bus"), None);
            Route::Bus(s.add_bus(&bus, format))
        });
        let solo = t.solo && self.new_session;
        if t.solo && !solo {
            self.notes.add("Solo is not taken over, as it would silence the session's own tracks", &*t.name);
        }
        if t.volume_db > FADER_DB.1 {
            self.notes.add("Faders that go higher here than +12 dB are at +12 dB", &*t.name);
        }
        let Some(track) = s.track_mut(id) else { return Ok(()) };
        track.inactive = !t.active && kind != TrackKind::Master;
        track.color = t.color.unwrap_or(track.color);
        track.comments.clone_from(&t.comment);
        truncate_chars(&mut track.comments, MAX_COMMENT_CHARS);
        if kind != TrackKind::Master {
            track.folder = parent;
        }
        if kind != TrackKind::BasicFolder {
            mix(track, t, solo);
        }
        if let Some(input) = input {
            track.mixer.input = input;
        }
        if let Some(playlist) = track.playlist_mut().filter(|_| kind == TrackKind::Audio) {
            playlist.clips = clips;
        }
        Ok(())
    }

    /// As wide as the widest file it plays, or as its channel when it plays none. Folders and the main fader are stereo,
    /// or as wide as the main output when a track in the song is wider.
    fn format(&self, t: &SongTrack) -> ChannelFormat {
        if t.kind == SongTrackKind::Audio {
            let widest = t.clips.iter().filter_map(|c| self.sources.get(&c.file)).map(|s| s.channels).max();
            let told = || t.channels.and_then(|n| usize::try_from(n).ok()).filter(|n| (1..=64).contains(n));
            return crate::io::new_track_format(widest.or_else(told).unwrap_or(2));
        }
        if self.wide { self.session.main_format() } else { ChannelFormat::Stereo }
    }

    /// The nearest folder around `t` that is imported.
    fn parent(&self, t: &SongTrack) -> Option<TrackId> {
        // A folder comes before its tracks, so each step goes back in the list.
        let outer = |i: &usize| self.song.tracks.get(*i).and_then(|t| t.folder).filter(|next| next < i);
        std::iter::successors(t.folder, outer).find_map(|i| self.ids.get(&i).copied())
    }

    /// Sends a track where its channel goes: into the bus of the first folder on the way that is imported, or to the main mix.
    fn output(&mut self, index: usize) {
        let next = |i: &usize| {
            let t = self.song.tracks.get(*i)?;
            match t.output {
                SongOutput::Folder => t.folder,
                SongOutput::Main => None,
                SongOutput::Track(to) => Some(to),
            }
        };
        let bus = |i: usize| self.session.track(*self.ids.get(&i)?).filter(|t| t.kind == TrackKind::Folder).map(|t| t.mixer.input.clone());
        // Every step is kept, so that many channels on one long way take that way once.
        let (mut passed, mut at) = (Vec::new(), next(&index));
        let end = loop {
            let Some(i) = at else { break None };
            if let Some(known) = self.ways.get(&i) {
                break known.clone();
            }
            // Until the end is known: a way that comes back here goes to the main mix.
            self.ways.insert(i, None);
            passed.push(i);
            if let Some(bus) = bus(i) {
                break Some(bus);
            }
            at = next(&i);
        };
        for i in passed {
            self.ways.insert(i, end.clone());
        }
        let Some(bus) = end else { return };
        let track = self.ids.get(&index).and_then(|id| self.session.track_mut(*id));
        if let Some(track) = track.filter(|t| t.kind != TrackKind::Master) {
            track.mixer.output = bus;
        }
    }

    /// The track's clips whose files were read, from left to right. One that comes as several here, such as the passes of a loop,
    /// lies over the others as one.
    fn clips(&mut self, t: &SongTrack) -> Result<Vec<Clip>> {
        let mut clips: Vec<Clip> = Vec::with_capacity(t.clips.len());
        // What is left of the clips under this one, by start, each with the end of the clip it is part of, and what this one cut off.
        let (mut under, mut aside): (Vec<(usize, i64)>, Vec<_>) = (Vec::new(), Vec::new());
        // All parts of this one, and those that still play where the next one starts.
        let (mut own, mut sounding): (Vec<usize>, Vec<usize>) = (Vec::new(), Vec::new());
        let mut number = None;
        for c in &t.clips {
            let Some(Played { id, frames, .. }) = self.sources.get(&c.file).copied() else { continue };
            let rate = self.session.sample_rate.hz();
            if c.start + c.length > MAX_POSITION as f64 / f64::from(rate) {
                self.notes.add("Left out: Clips that end past the session's time limit", &*c.name);
                continue;
            }
            let clip_id = ClipId(self.session.alloc());
            let Some(clip) = place(c, clip_id, id, frames, rate) else {
                self.notes.add("Left out: Clips that lie outside their file or are shorter than a sample", &*c.name);
                continue;
            };
            // A muted clip is silent: what lies under it is heard.
            if clip.muted {
                clips.push(clip);
                continue;
            }
            if number != Some(c.of.number) {
                number = Some(c.of.number);
                let (from, end) = (samples(c.of.start, rate), own.iter().filter_map(|i| clips.get(*i)).map(Clip::end).max().unwrap_or(0));
                under.extend(own.drain(..).map(|i| (i, end)));
                under.append(&mut aside);
                under.retain(|(i, _)| clips.get(*i).is_some_and(|before| before.end() > from));
                under.sort_by_key(|(i, _)| clips.get(*i).map_or(0, |before| before.start));
                self.overlaps += under.len();
                sounding.clear();
            }
            self.overlaps += sounding.len();
            if self.overlaps > MAX_OVERLAPS || clips.len() > MAX_PARTS {
                return Err(bad("too many clips lie over each other"));
            }
            // Two clips that overlap play together here, which is right only for a crossfade: the fade-in covers the end of the other.
            let full = samples(c.of.full, rate);
            for (i, end) in &mut under {
                let Some(before) = clips.get_mut(*i).filter(|before| before.start < clip.end()) else { break };
                self.overlaps += 1;
                if before.end() <= clip.start || *end <= full + 1 {
                    continue;
                }
                if let Some(rest) = self.cut(before, &clip) {
                    aside.push((*i, *end));
                    *i = clips.len();
                    clips.push(rest);
                }
            }
            sounding.retain(|i| clips.get(*i).is_some_and(|before| before.end() > clip.start));
            let mut rests = Vec::new();
            for i in &sounding {
                // What is left of a clip after another one can start later than this clip ends.
                let Some(before) = clips.get_mut(*i).filter(|before| before.start < clip.end()) else { continue };
                if before.start > clip.start || clip.fade_in.len + 1 < before.end() - clip.start {
                    rests.extend(self.cut(before, &clip));
                }
            }
            for part in std::iter::once(clip).chain(rests) {
                own.push(clips.len());
                sounding.push(clips.len());
                clips.push(part);
            }
        }
        clips.retain(|c| c.length > 0);
        clips.sort_by_key(|c| c.start);
        Ok(clips)
    }

    /// Takes the part under `over` out of `before`, and gives what goes on after it.
    fn cut(&mut self, before: &mut Clip, over: &Clip) -> Option<Clip> {
        self.notes.add("Clips that lie under another one are cut where it plays", &*before.name);
        bend_fades(before, over.start, over.end(), self.session.sample_rate.hz());
        let rest = (before.end() > over.end()).then(|| rest(before, over.end(), ClipId(self.session.alloc())));
        before.length = (over.start - before.start).max(0);
        before.fade_out.len = 0;
        cut_line(&mut before.gain_env, before.length);
        rest
    }

    fn markers(&mut self) {
        let rate = self.session.sample_rate.hz();
        for (i, m) in self.song.markers.iter().enumerate() {
            let at = samples(m.at, rate);
            let mut name = if m.name.trim().is_empty() { format!("Marker {}", i + 1) } else { m.name.clone() };
            truncate_chars(&mut name, MAX_NAME_CHARS);
            let id = self.session.add_marker(&name, MarkerKind::Marker, at, at);
            if let Some(marker) = self.session.markers.iter_mut().find(|m| m.id == id) {
                marker.color = m.color;
            }
        }
    }
}

/// Moves the fades of `clip` that a cut from `from` to `to` goes through into its gain line, so what is left plays as loud as it did.
fn bend_fades(clip: &mut Clip, from: i64, to: i64, rate: u32) {
    let seconds = |samples: i64| samples as f64 / f64::from(rate);
    let (length, fade_in, fade_out) = (clip.length, clip.fade_in.len, clip.fade_out.len);
    let mut line: Vec<_> = clip.gain_env.iter().map(|(at, db)| (seconds(*at), *db)).collect();
    if fade_in > 0 && from < clip.start + fade_in {
        line = add_lines(&line, fade_line(0.0, seconds(fade_in)));
        clip.fade_in.len = 0;
    }
    if fade_out > 0 && to > clip.end() - fade_out {
        line = add_lines(&line, fade_line(seconds(length), seconds(length - fade_out)));
        clip.fade_out.len = 0;
    }
    if (clip.fade_in.len, clip.fade_out.len) != (fade_in, fade_out) {
        clip.gain_env = gain_line(&line, rate);
    }
}

/// What is left of `clip` from `at` on, as a clip of its own.
fn rest(clip: &Clip, at: i64, id: ClipId) -> Clip {
    let (mut rest, by) = (clip.clone(), at - clip.start);
    rest.id = id;
    rest.fade_in.len = 0;
    rest.trim_start_to(at);
    let line: Vec<_> = clip.gain_env.iter().map(|(at, db)| ((at - by) as f64, *db)).collect();
    rest.gain_env = gain_line(&line, 1);
    rest
}

/// Seconds as samples, within the session's range.
fn samples(seconds: f64, rate: u32) -> i64 {
    // (in range before the cast, and never NaN: the reader refuses those)
    (seconds * f64::from(rate)).round().clamp(0.0, MAX_POSITION as f64) as i64
}

/// The clip on a file of `frames`, or nothing when no sample of it is left.
fn place(c: &SongClip, id: ClipId, source: SourceId, frames: u64, rate: u32) -> Option<Clip> {
    let (start, end) = (samples(c.start, rate), samples(c.start + c.length, rate));
    let offset = samples(c.offset, rate);
    let length = (end - start).min(i64::try_from(frames).unwrap_or(i64::MAX) - offset);
    if length <= 0 {
        return None;
    }
    let mut name = c.name.clone();
    truncate_chars(&mut name, MAX_NAME_CHARS);
    let mut clip = Clip::audio(id, name, source, offset, start, length);
    // The file doesn't say how a fade curves.
    let fade = |len: i64| Fade { len, shape: FadeShape::EqualPower, curvature: 0.0 };
    clip.fade_in = fade(samples(c.fade_in, rate).min(length));
    clip.fade_out = fade(samples(c.fade_out, rate).min(length - clip.fade_in.len));
    clip.muted = c.muted;
    clip.color = c.color;
    match c.gain.as_slice() {
        [] => {}
        [(_, db)] => clip.gain_db = db.clamp(GAIN_DB.0, GAIN_DB.1),
        line => {
            clip.gain_env = gain_line(line, rate);
            cut_line(&mut clip.gain_env, length);
        }
    }
    Some(clip)
}

/// The points in samples, each after the one before it. Points before the clip meet its start.
fn gain_line(line: &[(f64, f32)], rate: u32) -> Vec<(i64, f32)> {
    let mut points: Vec<(f64, f32)> = Vec::with_capacity(line.len());
    for (at, db) in line {
        let (at, db) = (at * f64::from(rate), db.clamp(GAIN_DB.0, GAIN_DB.1));
        match points.last().copied() {
            // Where the line crosses the start of the clip.
            Some((before, level)) if before < 0.0 && at > 0.0 => {
                points.clear();
                points.push((0.0, level + (db - level) * (-before / (at - before)) as f32));
                points.push((at, db));
            }
            Some((before, _)) if before < 0.0 => points = vec![(at, db)],
            _ => points.push((at, db)),
        }
    }
    let mut out: Vec<(i64, f32)> = Vec::with_capacity(points.len());
    for (at, db) in points {
        let mut at = at.round().clamp(0.0, MAX_POSITION as f64) as i64;
        if let Some((before, _)) = out.last() {
            // A step: two points at one time, a sample apart here.
            at = at.max(before + 1);
        }
        out.push((at, db));
    }
    out
}

/// Ends a gain line at `length`, at the level it has there.
fn cut_line(line: &mut Vec<(i64, f32)>, length: i64) {
    let Some(i) = line.iter().position(|(at, _)| *at > length) else { return };
    let after = line.get(i).copied();
    let before = i.checked_sub(1).and_then(|i| line.get(i)).copied();
    line.truncate(i);
    match (before, after) {
        (Some((from, a)), Some((to, b))) if from < length => line.push((length, a + (b - a) * ((length - from) as f64 / (to - from) as f64) as f32)),
        (None, Some((_, level))) => line.push((0, level)),
        _ => {}
    }
}

fn mix(track: &mut Track, t: &SongTrack, solo: bool) {
    let m = &mut track.mixer;
    m.volume_db = t.volume_db.clamp(FADER_DB.0, FADER_DB.1);
    m.mute = t.mute;
    m.solo = solo;
    let pan = t.pan.clamp(-1.0, 1.0);
    match m.pan.as_mut_slice() {
        [one] => *one = pan,
        // Left and right each have their own: the far side moves toward the near one.
        [left, right] => (*left, *right) = (-1.0 + 2.0 * pan.max(0.0), 1.0 + 2.0 * pan.min(0.0)),
        _ => {}
    }
}

#[cfg(test)]
mod tests;
