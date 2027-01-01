//! AAF boundary: the reusable interchange crate constructs the source document, then this module
//! verifies and decodes media and maps new tracks into the destination as one undoable edit.
#[cfg(not(target_arch = "wasm32"))]
mod embedded;
#[cfg(any(unix, windows))]
mod linked;
use crate::{Engine, EngineError, Result};
use serde_json::{Value, json};
use soundcraft_interchange::{Imported, Media, Plan, build_session};
use soundcraft_model::{ClipContent, ClipId, MAX_NAME_CHARS, MarkerId, Session, Source, SourceAudio, SourceId, TrackId};
use soundcraft_time::MAX_POSITION;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};

fn bad(message: impl Into<String>) -> EngineError {
    EngineError::Io(message.into())
}

/// Whether an import with these parameters brings in the composition's markers.
#[cfg(not(target_arch = "wasm32"))]
fn with_markers(params: &Value) -> Result<bool> {
    params.get("markers").map_or(Ok(true), |v| v.as_bool().ok_or_else(|| bad("`markers` must be true or false")))
}

fn stop() -> EngineError {
    bad("the import was stopped")
}

pub fn preview(engine: &Engine, path: &str, media_dir: &str, composition: Option<&str>) -> Result<Value> {
    // OMF is read only through the embedded reader, which the web build does not have: say so
    // rather than let the external AAF reader fail on it.
    #[cfg(target_arch = "wasm32")]
    if Path::new(path).extension().is_some_and(|e| e.eq_ignore_ascii_case("omf")) {
        return Err(bad("OMF import is not available in the web build; open the file in the desktop app"));
    }
    #[cfg(not(target_arch = "wasm32"))]
    let chosen = match embedded::analyze(engine, path, media_dir, composition)? {
        embedded::Analysis::Embedded(preview) => return Ok(preview),
        embedded::Analysis::External(chosen) => chosen,
    };
    #[cfg(not(target_arch = "wasm32"))]
    let composition = chosen.as_deref().or(composition);
    let session = engine.session();
    let session_rate = (!is_empty(session)).then(|| session.sample_rate.hz());
    let plan = crate::io::read_aaf_plan(path, media_dir, composition, session_rate)?;
    let mut parsed: Plan = serde_json::from_value(plan).map_err(|e| bad(e.to_string()))?;
    #[cfg(any(unix, windows))]
    let (linked, offline) = linked::locate(engine, &mut parsed, media_dir).map(|l| (l.linked, l.offline))?;
    #[cfg(not(any(unix, windows)))]
    let (linked, offline) = (0, Vec::<String>::new());
    let _ = engine;
    if parsed.sources.is_empty() {
        return Err(bad(parsed.warnings.join("; ")));
    }
    let plan = json!(parsed);
    let built = build_session(parsed).map_err(|e| bad(e.to_string()))?;
    let s = built.session;
    let tracks: Vec<_> = s
        .tracks
        .iter()
        .enumerate()
        .map(|(index, t)| json!({"index": index, "name": t.name, "channels": t.channels(), "clips": t.clips().len()}))
        .collect();
    let warnings = [offline, built.report.warnings].concat();
    Ok(json!({"plan": plan, "name": s.name, "sample_rate": s.sample_rate.hz(), "frame_rate": s.frame_rate.label(),
        "timecode_start": s.timecode_start, "start_timecode": s.format_position(0, soundcraft_time::TimeFormat::Timecode),
        "sources": s.sources.len(), "linked": linked, "tracks": tracks, "warnings": warnings}))
}

/// Reads the decoded audio of an incoming session's sources into its pool. An import builds and
/// checks its tracks first and runs this only after the destination's checks pass. It gives up, with
/// an error, soon after the second argument says to. Gives what the report has to say of what it read.
type Decode = Box<dyn FnOnce(&mut Session, &dyn Fn() -> bool) -> Result<Vec<String>> + Send>;

/// How an import places what it brings in.
struct Placing {
    mapping: String,
    offset: i64,
    media: String,
}

/// The reading step of an AAF import, for an app to run off the UI thread: it borrows nothing. The
/// checks an import makes before it reads anything have passed. Give the result to
/// [`Engine::offer_aaf`], then run `file.import_aaf` with the same parameters.
pub struct AafImport {
    params: Value,
    built: Imported,
    decode: Decode,
    roots: Option<Arc<crate::file_access::AutomationRoots>>,
}

/// The tracks of an AAF import with their audio, read by [`AafImport::run`].
pub struct AafRead {
    params: Value,
    built: Imported,
}

impl AafImport {
    /// Checks an import with the parameters of `file.import_aaf`, as the command does before it reads.
    pub fn new(engine: &Engine, params: &Value) -> Result<Self> {
        let placing = placing(params)?;
        let (built, decode) = build(engine, params)?;
        place(engine.session(), &placing, &mut built.session.clone())?;
        Ok(Self { params: params.clone(), built, decode, roots: crate::file_access::current() })
    }

    /// Reads the audio, giving up (with an error) soon after `stopped` says to.
    pub fn run(self, stopped: impl Fn() -> bool) -> Result<AafRead> {
        let Self { params, mut built, decode, roots } = self;
        let notes = crate::file_access::confine(roots.as_ref(), || decode(&mut built.session, &stopped))?;
        built.report.warnings.extend(notes);
        Ok(AafRead { params, built })
    }
}

/// No destination mutation until all options, times and decoded source files have been checked.
/// External WAV and AIFF sources are confined to the supplied media folder, and MXF recordings to it and the
/// Media Folders. Embedded sources are
/// read from the original AAF after checking its preview token and automation roots.
/// Source audio is read only after the destination's sample rate and the mapped clip positions
/// are checked, so an import refused for either reads no media. Tracks that [`AafImport::run`] read
/// for the same parameters are taken from `offered`; they are checked against the destination as it is
/// now.
pub fn import_into(engine: &Engine, params: &Value, offered: Option<AafRead>) -> Result<(Session, Value)> {
    let placing = placing(params)?;
    if let Some(mut read) = offered.filter(|read| read.params == *params) {
        let shift = place(engine.session(), &placing, &mut read.built.session)?;
        return merge(engine.session(), &placing, shift, read.built);
    }
    let (mut built, decode) = build(engine, params)?;
    let shift = place(engine.session(), &placing, &mut built.session)?;
    let notes = decode(&mut built.session, &|| false)?;
    built.report.warnings.extend(notes);
    merge(engine.session(), &placing, shift, built)
}

fn placing(params: &Value) -> Result<Placing> {
    let media = params.get("media").and_then(Value::as_str).unwrap_or("copy");
    if media != "copy" {
        return Err(bad("only copy is supported: WAV and AIFF audio is copied into the session, and MXF recordings stay where they are"));
    }
    let mapping = params.get("mapping").and_then(Value::as_str).unwrap_or("absolute");
    if !matches!(mapping, "absolute" | "relative") {
        return Err(bad("mapping must be absolute or relative"));
    }
    let offset = match params.get("offset_samples") {
        None => 0,
        Some(v) => v.as_i64().filter(|n| n.abs_diff(0) <= MAX_POSITION as u64).ok_or_else(|| bad("invalid track offset in samples"))?,
    };
    Ok(Placing { mapping: mapping.to_owned(), offset, media: media.to_owned() })
}

/// Builds and checks the selected tracks, and returns them with the step that reads their audio.
fn build(engine: &Engine, params: &Value) -> Result<(Imported, Decode)> {
    let plan_value = params.get("plan").ok_or_else(|| bad("`plan` from file.preview_aaf is required"))?;
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(token) = plan_value.get("embedded_aaf") {
        return embedded::import(engine, token, params);
    }
    external(engine, plan_value, params)
}

/// Whether nothing is in the session yet, so that it takes the song's sample rate and timecode.
fn is_empty(session: &Session) -> bool {
    session.tracks.is_empty() && session.sources.is_empty()
}

/// Checks the built tracks against the destination and maps their positions. Returns the shift.
fn place(destination: &Session, placing: &Placing, incoming: &mut Session) -> Result<i64> {
    let empty = is_empty(destination);
    if !empty && incoming.sample_rate != destination.sample_rate {
        return Err(bad(format!(
            "sample rates differ: the song is {} Hz and this session {} Hz; import it into a new session",
            incoming.sample_rate.hz(),
            destination.sample_rate.hz()
        )));
    }
    let origin = if empty { incoming.timecode_start } else { destination.timecode_start };
    let shift = if placing.mapping == "absolute" { incoming.timecode_start.checked_sub(origin) } else { Some(0) }
        .and_then(|n| n.checked_add(placing.offset))
        .ok_or_else(|| bad("time mapping overflow"))?;
    for t in &mut incoming.tracks {
        for c in &mut t.playlist_mut().ok_or_else(|| bad("source playlist missing"))?.clips {
            c.start = c
                .start
                .checked_add(shift)
                .filter(|n| *n >= 0 && *n <= MAX_POSITION)
                .ok_or_else(|| bad("mapped clip precedes session start or exceeds time limit; choose relative mapping or another offset"))?;
            if c.start.checked_add(c.length).is_none_or(|n| n > MAX_POSITION) {
                return Err(bad("mapped end exceeds time limit"));
            }
        }
    }
    Ok(shift)
}

/// Merges placed tracks, whose audio was read, into a copy of the destination.
fn merge(destination: &Session, placing: &Placing, shift: i64, built: Imported) -> Result<(Session, Value)> {
    let incoming = built.session;
    let empty = is_empty(destination);
    let mut target = destination.clone();
    if empty {
        target.sample_rate = incoming.sample_rate;
        target.frame_rate = incoming.frame_rate;
        target.timecode_start = incoming.timecode_start;
        if target.name == "Untitled" {
            target.name = incoming.name.clone();
        }
    }
    let mut source_ids = HashMap::new();
    let (mut linked, mut offline) = (0usize, Vec::new());
    for mut src in incoming.sources {
        let old = src.id;
        src.id = SourceId(target.alloc());
        match incoming.pool.get(old) {
            Some(audio) => target.pool.insert(src.id, audio.clone()),
            // A recording that isn't found now keeps its edits, to come online later.
            None => offline.push(match &src.reference.location {
                Some(Err(why)) => format!("Offline: {}: {why}", src.name),
                _ => return Err(bad("decoded media missing")),
            }),
        }
        source_ids.insert(old, src.id);
        // Save writes the whole decoded source into the destination Audio Files folder, except an
        // MXF recording, which stays where it is.
        src.unsaved = src.media_identity.is_none();
        linked += usize::from(src.media_identity.is_some());
        target.sources.push(src);
    }
    let (mut track_ids, mut renamed) = (Vec::new(), Vec::new());
    // The names in the session and in the file: a number must not make a name that another of its tracks has.
    let mut taken: HashSet<String> = target.tracks.iter().chain(&incoming.tracks).map(|t| t.name.clone()).collect();
    for mut track in incoming.tracks {
        track.id = TrackId(target.alloc());
        let unique = |base: &str| {
            let name = target.unique_track_name(base);
            if name == track.name || !taken.contains(&name) {
                return name;
            }
            (1u64..).map(|i| format!("{base} {i}")).find(|n| !taken.contains(n)).unwrap_or(name)
        };
        let mut name = unique(&track.name);
        if name.chars().nth(MAX_NAME_CHARS).is_some() {
            // Its number makes it too long, and cut back it would be the taken name again.
            let mut base = track.name.clone();
            soundcraft_model::truncate_chars(&mut base, MAX_NAME_CHARS - 8);
            name = unique(&base);
        }
        taken.insert(name.clone());
        if name != track.name {
            renamed.push(format!("Track {} is renamed to {name}", track.name));
        }
        track.name.clone_from(&name);
        for playlist in &mut track.playlists {
            playlist.name = name.clone();
            for clip in &mut playlist.clips {
                clip.id = ClipId(target.alloc());
                if let ClipContent::Audio { source, .. } = &mut clip.content {
                    *source = *source_ids.get(source).ok_or_else(|| bad("source mapping missing"))?;
                }
            }
        }
        track_ids.push(track.id);
        target.tracks.push(track);
    }
    let mut warnings = built.report.warnings;
    warnings.append(&mut renamed);
    let (mut markers, mut outside) = (0usize, 0usize);
    // Numbers after the highest one in use, then any free one below it.
    let used: HashSet<u32> = target.markers.iter().map(|m| m.number).collect();
    let highest = used.iter().copied().max().unwrap_or(0);
    let mut free = (highest.saturating_add(1)..=u32::MAX).chain(1..=highest).filter(|n| !used.contains(n));
    for mut marker in incoming.markers {
        let place = |at: i64| at.checked_add(shift).filter(|n| (0..=MAX_POSITION).contains(n));
        let Some((start, end)) = place(marker.start).zip(place(marker.end)) else {
            outside += 1;
            continue;
        };
        (marker.start, marker.end) = (start, end);
        marker.number = free.next().ok_or_else(|| bad("the session has no marker number left"))?;
        marker.id = MarkerId(target.alloc());
        target.markers.push(marker);
        markers += 1;
    }
    target.markers.sort_by_key(|m| m.start);
    if outside > 0 {
        warnings.push(format!("Markers before the session start or past its time limit were left out ({outside} occurrences)"));
    }
    let first_clip = target.tracks.iter().filter(|t| track_ids.contains(&t.id)).flat_map(|t| t.clips()).map(|c| c.start).min();
    let report = json!({"first_clip_sample":first_clip,"tracks":track_ids,"sources":source_ids.len(),"markers":markers,"warnings":warnings,"handles":built.report.handles,"mapping":placing.mapping,"shift_samples":shift,"media":placing.media,"linked":linked,"offline":offline});
    Ok((target, report))
}

fn selection(params: &Value, count: usize) -> Result<HashSet<usize>> {
    let indices = params.get("selected").and_then(Value::as_array).ok_or_else(|| bad("`selected` track indices required"))?;
    let mut selected = HashSet::new();
    for v in indices {
        let n = v.as_u64().and_then(|n| usize::try_from(n).ok()).filter(|n| *n < count).ok_or_else(|| bad("invalid source track index"))?;
        if !selected.insert(n) {
            return Err(bad("duplicate source track selection"));
        }
    }
    if selected.is_empty() {
        return Err(bad("select at least one source track"));
    }
    Ok(selected)
}

/// Plain AIFF uses integer PCM. AIFF-C can require a different decoder.
pub(crate) fn is_pcm_aiff(bytes: &[u8]) -> bool {
    bytes.starts_with(b"FORM") && bytes.get(8..12) == Some(b"AIFF")
}

/// How many f32 samples an imported source keeps in memory; `None` for one too long to import. One
/// `converted` to the song's rate is held whole.
fn held_cost(frames: u64, channels: u16, converted: bool) -> Option<u64> {
    #[cfg(any(unix, windows))]
    if !converted {
        return crate::io::managed::linked_cost(frames, channels);
    }
    #[cfg(not(any(unix, windows)))]
    let _ = converted;
    frames.checked_mul(u64::from(channels))
}

fn held_source_cost(src: &soundcraft_model::Source, converted: bool) -> Option<u64> {
    #[cfg(any(unix, windows))]
    if !converted {
        let cost = if src.media_identity.is_some() { crate::io::managed::linked_cost } else { crate::io::managed::wav_cost };
        return cost(src.frames, src.channels);
    }
    held_cost(src.frames, src.channels, converted)
}

/// Builds and checks the selected tracks of a plan and returns them with the step that reads the
/// WAV, AIFF and MXF recordings they use, which runs after the destination's checks.
fn external(engine: &Engine, plan_value: &Value, params: &Value) -> Result<(Imported, Decode)> {
    let mut plan: Plan = serde_json::from_value(plan_value.clone()).map_err(|e| bad(e.to_string()))?;
    // The plan comes from the caller, so its media is confined again here, not only at analysis.
    let media_dir = params.get("media_dir").and_then(Value::as_str).ok_or_else(|| bad("`media_dir` used for file.preview_aaf is required"))?;
    crate::file_access::check_read(media_dir).map_err(EngineError::Io)?;
    let selected = selection(params, plan.tracks.len())?;
    let mut i = 0;
    plan.tracks.retain(|_| {
        let keep = selected.contains(&i);
        i += 1;
        keep
    });
    let used: HashSet<String> = plan.tracks.iter().flat_map(|t| t.clips.iter().map(|c| c.source.clone())).collect();
    plan.sources.retain(|s| used.contains(&s.key));
    // Each WAV or AIFF must be a file in the media folder; preview hands back the folder's real path, which
    // on a mapped drive names the share.
    if plan.sources.iter().any(|m| m.file_reference.is_none()) {
        let folder = crate::io::MediaFolder::new(media_dir)?;
        for src in plan.sources.iter_mut().filter(|m| m.file_reference.is_none()) {
            src.path = crate::io::media_file_path(&src.path, &folder)?;
        }
    }
    #[cfg(any(unix, windows))]
    for media in plan.sources.iter_mut().filter(|m| m.file_reference.is_some()) {
        media.path = linked::hint(engine, media, Path::new(media_dir))?;
    }
    // What the plan says each file holds, to check it against: a converted source, made from it
    // below, is described at the song's rate.
    let files: Vec<Media> = plan.sources.clone();
    let rate = plan.sample_rate;
    let built = build_session(plan).map_err(|e| bad(e.to_string()))?;
    let mut held_samples = 0u64;
    let mut reader = FileReader::new(engine, media_dir, rate);
    for (src, file) in built.session.sources.iter().zip(&files) {
        #[cfg(not(any(unix, windows)))]
        if src.media_identity.is_some() {
            return Err(bad("MXF recordings need the desktop app"));
        }
        let converted = file.sample_rate != rate;
        if converted && !crate::io::fits_whole(file.frames, file.channels, file.sample_rate, rate) {
            return Err(bad(format!("too long to convert: {}", src.path)));
        }
        // A file absent at the memory check costs nothing. Keep it offline for this import
        // even if it appears before the background read.
        let away = file.missing && src.media_identity.is_none() && !crate::io::is_there(Path::new(&src.path));
        if away {
            reader.offline.insert(src.id);
        }
        let cost = if away { Some(0) } else { held_source_cost(src, converted) };
        held_samples = cost
            .and_then(|cost| held_samples.checked_add(cost))
            .filter(|n| *n <= crate::io::MAX_IMPORT_SAMPLES as u64)
            .ok_or_else(|| bad("selected recordings exceed the import memory limit; select fewer tracks"))?;
        if src.media_identity.is_none() {
            if !Path::new(&src.path).is_absolute() {
                return Err(bad("source paths must be absolute"));
            }
            if !away {
                crate::io::check_in_media_dir(Path::new(&src.path), Path::new(media_dir), true)?;
            }
        }
    }
    let decode: Decode = Box::new(move |incoming: &mut Session, stopped: &dyn Fn() -> bool| {
        for (src, file) in incoming.sources.iter_mut().zip(&files) {
            if let Some(audio) = reader.read(src, file, stopped)? {
                incoming.pool.insert(src.id, audio);
            }
        }
        Ok(Vec::new())
    });
    Ok((built, decode))
}

/// Reads the WAV, AIFF and MXF recordings of an import, whose checks have passed.
struct FileReader {
    media_dir: String,
    /// Sources left out of the external plan's memory budget.
    offline: HashSet<SourceId>,
    /// The song's sample rate.
    rate: u32,
    quality: crate::SrcQuality,
    #[cfg(any(unix, windows))]
    finder: crate::io::managed::Finder,
}

impl FileReader {
    fn new(engine: &Engine, media_dir: &str, rate: u32) -> Self {
        Self {
            media_dir: media_dir.to_owned(),
            offline: HashSet::new(),
            rate,
            quality: engine.src_quality(),
            #[cfg(any(unix, windows))]
            finder: crate::io::managed::Finder::for_import(engine, Path::new(media_dir)),
        }
    }

    /// The audio of `src`, which `file` describes. `None` when it isn't there: `src` then says why.
    fn read(&mut self, src: &mut Source, file: &Media, stopped: &dyn Fn() -> bool) -> Result<Option<Arc<SourceAudio>>> {
        let (rate, quality) = (self.rate, self.quality);
        if stopped() {
            return Err(stop());
        }
        #[cfg(any(unix, windows))]
        if src.media_identity.is_some() {
            let audio = linked::load(&mut self.finder, src, rate, stopped);
            // Not a recording that is offline: it wasn't read to its end.
            return if stopped() { Err(stop()) } else { Ok(audio) };
        }
        // A WAV or AIFF the preview didn't find keeps its edits, and plays once a session that names it is
        // opened with the file in place.
        if file.missing && (self.offline.contains(&src.id) || !crate::io::is_there(Path::new(&src.path))) {
            src.reference.location = Some(Err(format!("{}: file not found", src.path)));
            return Ok(None);
        }
        // Confined again right before the read, in case the folder changed since the check above.
        crate::io::check_in_media_dir(Path::new(&src.path), Path::new(&self.media_dir), true)?;
        if file.missing {
            // When the exact file returns before the memory check, bind its header now.
            let (_, aiff) = crate::io::open_aaf_pcm(Path::new(&src.path))?;
            src.format = if aiff { soundcraft_model::FileFormat::Aiff } else { soundcraft_model::FileFormat::Wav };
        }
        let changed = || bad(format!("media changed since analysis: {}", src.path));
        // A long WAV or AIFF plays from where it is until the session is saved, which copies it. One
        // that has to be converted is read whole.
        #[cfg(any(unix, windows))]
        if crate::io::managed::plays_from_disk(file.frames, file.channels) {
            let described = (file.sample_rate, file.channels, file.frames);
            let loaded = crate::io::managed::load_described(src, Path::new(&src.path), (rate, quality), described, stopped)?;
            let streamed = soundcraft_mix::streamed(&loaded.audio).is_some();
            // Only a converted one was counted as held whole.
            if loaded.metadata.0 != src.format || streamed == (file.sample_rate != rate) {
                return Err(changed());
            }
            if streamed {
                src.reference.digest = Some(loaded.digest);
            }
            return Ok(Some(loaded.audio));
        }
        let bytes = crate::io::read_interchange_file(Path::new(&src.path), 512 * 1024 * 1024)?;
        if src.format == soundcraft_model::FileFormat::Aiff && !is_pcm_aiff(&bytes) {
            return Err(changed());
        }
        let info = craft_audio::probe(&bytes, None).map_err(|e| bad(e.to_string()))?;
        if (info.sample_rate, info.channels, info.frames) != (file.sample_rate, file.channels, file.frames)
            || soundcraft_model::FileFormat::of(&info) != src.format
        {
            return Err(changed());
        }
        let options = craft_audio::DecodeOptions::default().with_max_samples(file.frames * u64::from(file.channels));
        let (_, buffer) = craft_audio::decode_with(&bytes, None, &options).map_err(|e| bad(e.to_string()))?;
        let buffer = crate::io::at_rate(buffer, rate, quality, crate::io::MAX_IMPORT_SAMPLES)
            .map_err(|e| bad(format!("{}: {}", src.path, e.message("too long to convert"))))?;
        Ok(Some(Arc::new(SourceAudio::new(buffer))))
    }
}
