//! Import, export, save/load, rendering helpers (bounce, consolidate, commit) and analysis.

use crate::{Engine, EngineError, Result};
use craft_audio::{AudioBuffer, EncodeOptions};
use serde_json::{Value, json};
use soundcraft_model::FileFormat;
use soundcraft_model::{BusId, ChannelFormat, Clip, ClipContent, Session, Source, SourceAudio, SourceId, TrackId, TrackKind};
use soundcraft_time::{Range, Samples};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

mod bundle;
mod import;
#[cfg(any(unix, windows))]
pub mod managed;
mod midi;
mod midi_take;
mod record;
mod render;
mod session;
mod strip;

use bundle::BundleLimits;
pub use bundle::{BUNDLE_EXTENSION, open_session_bytes, session_bundle};
#[cfg(any(unix, windows))]
pub use import::decode_link;
pub use import::{DecodedImport, add_source, decode_import, import_audio_bytes, load_sampler_bytes, relink_videos};
pub(crate) use import::{MAX_IMPORT_SAMPLES, at_rate, place_decoded};
pub use midi::{export_midi, import_midi_bytes};
pub use midi_take::{
    MAX_MIDI_TAKE_EVENTS, MidiPass, MidiTake, MidiTakeEvent, add_midi_recording, add_midi_recording_from, midi_record_inputs, records_midi,
};
pub use record::{Recording, Take, add_recording, finish_recording, live_span, place_recording, take_file_samples, take_part};
pub(crate) use render::render_track_checked;
pub use render::{commit_track, consolidate, refuse_longer, render_clip_gain, render_limit, sanitize_name};
pub(crate) use session::{SourceReader, linked, open_session_linked};
pub use session::{open_session, save_copy, save_session, save_session_copy};
pub use strip::{StripMode, StripNames, StripScan, bounded_to_track, name_stripped_clips, strip_silence, strip_silence_ranges, transients_in};

// ─── Checked file access ──────────────────────────────────────────────────────────────────────
//
// Every file a command names by path is read and written through the helpers below, so the
// automation roots (`crate::file_access`, `soundcraft-cli mcp --automation-read-root` and
// `--automation-write-root`) are checked in one place. A test in `file_access` keeps the rest of
// the engine from calling `std::fs` itself. Audio is decoded into the session's pool the moment it
// enters it (import, open, sampler load), so playback and bounce read nothing from disk and
// need no check of their own.

/// The bytes of the file at `path`, which must be inside the automation read root when there is
/// one. Only a regular file qualifies: a device or a pipe named by a session or a command would
/// never end or never answer. Errors name the file.
pub fn read_file(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    read_file_within(path.as_ref(), false)
}

/// [`read_file`]; a `session` file is refused ([`session_size`]) past [`session_limit`].
fn read_file_within(path: &Path, session: bool) -> Result<Vec<u8>> {
    use std::io::Read as _;
    crate::file_access::check_read(path).map_err(EngineError::Io)?;
    let err = |err: std::io::Error| EngineError::Io(format!("{}: {err}", path.display()));
    let meta = std::fs::metadata(path).map_err(err)?;
    if !meta.is_file() {
        return Err(EngineError::Io(format!("{}: not a regular file", path.display())));
    }
    if !session {
        return std::fs::read(path).map_err(err);
    }
    session_size(path.display(), meta.len(), false)?;
    // The file may have grown since: never read more than one byte past the limit.
    let mut data = Vec::new();
    std::fs::File::open(path).map_err(err)?.take(session_limit().saturating_add(1)).read_to_end(&mut data).map_err(err)?;
    session_size(path.display(), data.len() as u64, false)?;
    Ok(data)
}

/// `O_NONBLOCK` of the platforms that have a FIFO to wait on (std has no name for it, and this crate has no unsafe
/// code or libc); 0 elsewhere, where a FIFO open still waits for a writer.
#[cfg(unix)]
const O_NONBLOCK: i32 = if cfg!(all(
    any(target_os = "linux", target_os = "android"),
    not(any(
        target_arch = "mips",
        target_arch = "mips32r6",
        target_arch = "mips64",
        target_arch = "mips64r6",
        target_arch = "sparc",
        target_arch = "sparc64"
    ))
)) {
    0x800
} else if cfg!(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly"
)) {
    0x4
} else {
    0
};

type RegularFile = std::fs::File;

fn open_regular(path: &Path) -> Result<RegularFile> {
    let err = |err: std::io::Error| EngineError::Io(format!("{}: {err}", path.display()));
    // opened without waiting for a FIFO's writer (the type is checked on the opened handle, below)
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, O_NONBLOCK);
    let file = options.open(path).map_err(err)?;
    if !file.metadata().map_err(err)?.is_file() {
        return Err(EngineError::Io(format!("{}: not a regular file", path.display())));
    }
    Ok(file)
}

/// The audio file at `path` as its headers describe it ([`craft_audio::Decoder::probe`]), read
/// through a checked handle ([`read_file`]'s checks): a WAV or AIFF is not read past its headers;
/// a file whose headers give no length is decoded to count it. (In the browser, which has no
/// files to read in place, the file is read whole first.)
pub(crate) fn probe_file(path: &Path) -> Result<craft_audio::AudioInfo> {
    #[cfg(target_arch = "wasm32")]
    let info = craft_audio::probe(&read_file(path)?, None);
    #[cfg(not(target_arch = "wasm32"))]
    let info = {
        crate::file_access::check_read(path).map_err(EngineError::Io)?;
        let file = open_regular(path)?;
        craft_audio::Decoder::open(file, None, &craft_audio::DecodeOptions::default()).and_then(craft_audio::Decoder::probe)
    };
    info.map_err(|err| EngineError::Io(format!("{}: {err}", path.display())))
}

/// [`read_file`] for a file that must lie inside `root` (a canonical folder): the file is opened
/// once, and the bytes come from that handle only after the handle is shown to be the file the
/// path resolves to inside `root`. A file swapped in for the path after a check by name is
/// refused instead of read. Where the handle's identity can't be read (non-Unix targets) the
/// resolved path is checked against `root` alone.
pub(crate) fn read_file_inside(path: &Path, root: &Path) -> Result<Vec<u8>> {
    use std::io::Read;
    crate::file_access::check_read(path).map_err(EngineError::Io)?;
    let err = |err: std::io::Error| EngineError::Io(format!("{}: {err}", path.display()));
    let mut file = open_regular(path)?;
    let key = canonical_path(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (a, b) = (file.metadata().map_err(err)?, std::fs::metadata(&key).map_err(err)?);
        if (a.dev(), a.ino()) != (b.dev(), b.ino()) {
            return Err(EngineError::Io(format!("{}: changed while it was opened", path.display())));
        }
    }
    if !key.starts_with(root) {
        return Err(EngineError::Io(format!("{}: outside the folder it must stay in", path.display())));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(err)?;
    Ok(bytes)
}

/// [`read_file`] as UTF-8 text.
pub fn read_text(path: impl AsRef<Path>) -> Result<String> {
    let path = path.as_ref();
    utf8(path, read_file(path)?)
}

fn utf8(path: &Path, bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes).map_err(|err| EngineError::Io(format!("{}: {err}", path.display())))
}

/// The largest session (`.scraft`) SoundCraft opens or saves. A session is read whole and parsed
/// in one go, so a larger one is refused by its size before it is read, and never written (it
/// could not be opened again); real sessions are far smaller.
pub const MAX_SESSION_BYTES: u64 = 256 << 20;

#[cfg(test)]
thread_local! {
    /// A smaller limit than [`MAX_SESSION_BYTES`] for the tests on this thread ([`SessionLimit`]).
    static TEST_SESSION_LIMIT: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// [`MAX_SESSION_BYTES`] (in tests, the limit a [`SessionLimit`] set on this thread).
pub(crate) fn session_limit() -> u64 {
    #[cfg(test)]
    if let Some(limit) = TEST_SESSION_LIMIT.with(std::cell::Cell::get) {
        return limit;
    }
    MAX_SESSION_BYTES
}

/// While it lives, sessions on this thread are opened and saved up to the limit given to
/// [`SessionLimit::set`] instead of [`MAX_SESSION_BYTES`], so tests reach it with small sessions.
#[cfg(test)]
pub(crate) struct SessionLimit;

#[cfg(test)]
impl SessionLimit {
    pub(crate) fn set(limit: u64) -> SessionLimit {
        TEST_SESSION_LIMIT.with(|l| l.set(Some(limit)));
        SessionLimit
    }
}

#[cfg(test)]
impl Drop for SessionLimit {
    fn drop(&mut self) {
        TEST_SESSION_LIMIT.with(|l| l.set(None));
    }
}

/// Refuses the session `name` of `len` bytes when it is larger than [`session_limit`]: too large
/// to open, or, when `saving`, to save.
pub(crate) fn session_size(name: impl std::fmt::Display, len: u64, saving: bool) -> Result<()> {
    craft_scraft_format::check_session_size(&name.to_string(), len, session_limit(), saving).map_err(|error| EngineError::Io(error.to_string()))
}

/// [`read_text`] for a session file: refused, unread, past [`session_limit`].
pub(crate) fn read_session_text(path: impl AsRef<Path>) -> Result<String> {
    let path = path.as_ref();
    craft_scraft_format::read_session_data(&path.display().to_string(), read_file_within(path, true)?, session_limit())
        .map_err(|error| EngineError::Io(error.to_string()))
}

/// A bare `.scraft` handed over as bytes (the browser) as text: refused, uncopied, past
/// [`session_limit`].
pub(crate) fn session_bytes_text(name: &str, bytes: &[u8]) -> Result<String> {
    craft_scraft_format::read_session_bytes(name, bytes, session_limit()).map_err(|error| EngineError::Io(error.to_string()))
}

/// Is there a file at `path` the automation read root lets us see? A path outside the root is
/// reported as not found, so a command can't probe for files beyond it.
pub fn file_found(path: impl AsRef<Path>) -> bool {
    let path = path.as_ref();
    crate::file_access::check_read(path).is_ok() && path.is_file()
}

/// Is there anything at `path` (a file, a folder, a link) inside the automation write root? A
/// command about to write there asks this, not [`file_found`]: a file the read root hides is still
/// written over. Outside the write root nothing is written, so nothing is probed.
pub fn writable_entry_found(path: impl AsRef<Path>) -> bool {
    let path = path.as_ref();
    crate::file_access::check_write(path).is_ok() && std::fs::symlink_metadata(path).is_ok()
}

/// A Media Folder may be on a disconnected drive. Reject a known non-directory,
/// checking the caller's read scope before inspecting the path.
#[cfg(any(unix, windows))]
fn check_media_folder(path: &Path) -> Result<()> {
    crate::file_access::check_read(path).map_err(EngineError::Io)?;
    if std::fs::metadata(path).is_ok_and(|m| !m.is_dir()) {
        return Err(EngineError::Io(format!("{} is not a directory", path.display())));
    }
    Ok(())
}

/// The file a path stored in the session file `session` refers to, or why it is not opened.
///
/// Every path a session names (audio sources, movies) goes through here before it reaches the
/// file system. A relative path is taken from the session's folder, and only files on this
/// computer or on the network share the session itself is on are opened (`craft_docpath`).
/// Paths the person picks in this session (imports) are not stored paths and skip this.
pub fn stored_path(stored: &str, session: &Path) -> std::result::Result<PathBuf, String> {
    let session = std::path::absolute(session).unwrap_or_else(|_| session.to_path_buf());
    craft_docpath::resolve_absolute(stored, Some(&session)).map_err(|why| format!("not opened: {why}"))
}

/// Create `dir` and its parents, inside the automation write root when there is one. The browser
/// has no folders: there each file is delivered by its name ([`write_file`]) and this does nothing.
pub(crate) fn make_dir(dir: impl AsRef<Path>) -> Result<()> {
    if cfg!(target_arch = "wasm32") {
        return Ok(());
    }
    let dir = dir.as_ref();
    // The empty folder of a bare file name ("t.scraft") is the working directory, which the root
    // check would refuse as an empty path.
    let checked = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
    crate::file_access::check_write(checked).map_err(EngineError::Io)?;
    std::fs::create_dir_all(dir).map_err(|err| EngineError::Io(format!("{}: {err}", dir.display())))
}

/// `path` with its links followed, inside the automation read root when there is one. The root is
/// checked on the path as named (links followed, a missing tail resolved by its nearest folder)
/// before anything is resolved, so a name that leads out of the root is refused the same way
/// whether or not it exists there.
pub(crate) fn canonical_path(path: impl AsRef<Path>) -> Result<PathBuf> {
    let path = path.as_ref();
    let checked = if path.as_os_str().is_empty() { Path::new(".") } else { path };
    crate::file_access::check_read(checked).map_err(EngineError::Io)?;
    std::fs::canonicalize(path).map_err(|err| EngineError::Io(format!("{}: {err}", path.display())))
}

/// Write `bytes` to the file at `path`, inside the automation write root when there is one.
pub(crate) fn write_path(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> Result<()> {
    let path = path.as_ref();
    crate::file_access::check_write(path).map_err(EngineError::Io)?;
    std::fs::write(path, bytes).map_err(|err| EngineError::Io(format!("{}: {err}", path.display())))
}

/// Import a movie: a Video track clip spanning the picture (the movie is referenced by `path`,
/// never copied) plus its audio on a new audio track when it has a usable audio stream. Fails
/// only when the file has neither a readable picture nor audio.
pub fn import_video_bytes(e: &mut Engine, path: &str, bytes: Vec<u8>, at: Samples) -> Result<Value> {
    let stem = Path::new(path).file_stem().and_then(OsStr::to_str).unwrap_or("Video").to_string();
    let ext = Path::new(path).extension().and_then(OsStr::to_str).unwrap_or("mp4").to_ascii_lowercase();
    let bytes: Arc<[u8]> = bytes.into();
    let movie = soundcraft_video::Movie::open(Arc::clone(&bytes)).map(|m| m.info().clone());
    let audio_name = format!("{stem} audio.{}", if ext == "mov" { "mp4" } else { ext.as_str() });
    let audio = import_audio_bytes(e, &audio_name, &bytes, Some(path), None, at);
    let info = match (movie, &audio) {
        (Ok(info), _) => info,
        (Err(verr), Ok(a)) => {
            e.message(format!("{stem}: imported the audio; no picture ({verr})"));
            return Ok(json!({"audio": a, "video": Value::Null, "video_error": verr.to_string()}));
        }
        (Err(verr), Err(aerr)) => return Err(EngineError::Io(format!("{path}: {verr}; no usable audio stream ({aerr})"))),
    };
    let abs = std::fs::canonicalize(path).map_or_else(|_| path.to_string(), |p| p.to_string_lossy().into_owned());
    let s = e.session_mut();
    let sr = s.sample_rate.as_f64();
    let len = (info.duration * sr).round();
    let len = if len.is_finite() { (len as Samples).clamp(1, sr as Samples * 3600 * 48) } else { 1 };
    let vid = SourceId(s.alloc());
    s.videos.push(soundcraft_model::VideoSource {
        id: vid,
        name: Path::new(path).file_name().and_then(OsStr::to_str).unwrap_or("movie").to_string(),
        path: abs,
        width: info.width,
        height: info.height,
        frame_rate: info.frame_rate,
        duration: info.duration,
        codec: info.codec.clone(),
        offline: None,
    });
    // Reuse the first Video track when the new clip does not overlap its clips; else add one at the top.
    let range = Range::new(at, at.saturating_add(len));
    let track = match s.tracks.iter().find(|t| t.kind == TrackKind::Video) {
        Some(t) if !t.clips().iter().any(|c| c.range().overlaps(&range)) => t.id,
        _ => {
            let id = s.add_track(TrackKind::Video, ChannelFormat::Mono, Some(&stem));
            if let Some(i) = s.track_index(id) {
                let t = s.tracks.remove(i);
                s.tracks.insert(0, t);
            }
            id
        }
    };
    let cid = s.new_clip_id();
    crate::edit::place_clip(s, track, Clip::video(cid, stem.clone(), vid, 0, at, len));
    if !info.decodable {
        e.message(format!("{stem}: {} pictures cannot be shown yet; the Video track shows the clip only", info.codec_detail));
    }
    if let Err(err) = &audio {
        e.message(format!("{stem}: no usable audio stream ({err})"));
    }
    Ok(json!({
        "video": {"track": track, "clip": cid, "source": vid, "length": len, "info": info},
        "audio": audio.as_ref().ok(),
        "audio_error": audio.as_ref().err().map(ToString::to_string),
    }))
}

/// A bounce of the main mix, or of one bus, over a range, written to its file block by block so no
/// bounce has to fit in memory, and rendered a slice at a time ([`Bounce::step`]) so a UI can show
/// progress. The file appears at its path only once complete; a bounce that fails, or is dropped
/// unfinished, leaves any older file there alone.
pub struct Bounce {
    session: Arc<Session>,
    path: PathBuf,
    part: PathBuf,
    range: Range,
    bus: Option<BusId>,
    fold: Option<ChannelFormat>,
    normalize: bool,
    /// Measuring the peak to normalize to, the first of two passes.
    measuring: bool,
    render: soundcraft_mix::RangeRender,
    block: Vec<Vec<f32>>,
    done: usize,
    gain: f32,
    peak: f32,
    meter: soundcraft_dsp::meter::LoudnessMeter,
    /// The file has an integer bit depth, so the encoder clips to full scale (a float file keeps its headroom).
    integer: bool,
    enc: Option<craft_audio::FileEncoder<Out>>,
    reads: Vec<(soundcraft_model::SourceId, u64)>,
    /// The error that stopped the bounce. A later `step` returns it again instead of finishing a file that is
    /// missing the block that failed.
    failed: Option<EngineError>,
}

/// The Broadcast Wave stamp of timeline position `at`: the session's timecode start plus `at`, in
/// samples since midnight (`bext` TimeReference; 0 before midnight).
fn time_stamp(s: &Session, at: Samples) -> craft_audio::BwfInfo {
    let time_reference = u64::try_from(s.timecode_start.saturating_add(at)).unwrap_or(0);
    craft_audio::BwfInfo::default().with_time_reference(time_reference)
}

/// A finished bounce: the size of its file and its levels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounced {
    pub bytes: u64,
    pub peak_db: f32,
    pub lufs: f32,
    pub true_peak_db: f32,
}

impl Bounce {
    /// Starts a bounce of `s`'s main mix, or of `bus`, over `r` to `path`: every channel (SMPTE/WAV
    /// order, with the WAV speaker mask of its format), or an ITU stereo fold-down when
    /// `fold_stereo`, peak-normalized to -0.1 dBFS when `normalize` (which renders twice).
    pub fn new(
        s: Arc<Session>,
        path: &Path,
        r: Range,
        opts: &EncodeOptions,
        bus: Option<BusId>,
        normalize: bool,
        fold_stereo: bool,
    ) -> Result<Bounce> {
        if r.len() > s.sample_rate.samples(MAX_BOUNCE_SECS) {
            return Err(EngineError::BadParams("file.bounce_mix".into(), "bounces are limited to 4 hours".into()));
        }
        let (fmt, channels, fold) = bounce_layout(&s, bus, fold_stereo);
        let name = path.file_name().map_or_else(|| "bounce".into(), |n| n.to_string_lossy().into_owned());
        let part = path.with_file_name(format!("{name}.part"));
        crate::file_access::check_write(path).map_err(EngineError::Io)?;
        crate::file_access::check_write(&part).map_err(EngineError::Io)?;
        // A WAV bounce says where it starts on the session's timecode, as other DAWs' bounces do,
        // so post and broadcast tools can place it (only WAV has a `bext` chunk to say it in).
        let mut opts = opts.clone();
        opts.bwf.get_or_insert_with(|| time_stamp(&s, r.start));
        // The speakers of the format's channels (none for Ambisonics), for the WAV speaker mask.
        let wide = u16::try_from(channels).unwrap_or(u16::MAX);
        let opts = &opts.with_layout(craft_audio::ChannelLayout::from_mask_and_channels(fmt.channel_mask(), wide));
        let enc = (|| -> std::result::Result<_, craft_audio::AudioError> {
            let enc = craft_audio::FileEncoder::new(Out::create(&part)?, opts, s.sample_rate.hz(), wide)?;
            enc.check_room(u64::try_from(r.len()).unwrap_or(0))?;
            Ok(enc)
        })()
        .map_err(|err| {
            let _ = std::fs::remove_file(&part);
            EngineError::Io(format!("{}: {err}", path.display()))
        })?;
        let render = soundcraft_mix::RangeRender::new(&s, bus, r, 1024);
        let reads = soundcraft_mix::read_failures_by_source(&s);
        let meter = soundcraft_dsp::meter::LoudnessMeter::new(s.sample_rate.as_f64() as f32, channels);
        Ok(Bounce {
            session: s,
            path: path.to_path_buf(),
            part,
            range: r,
            bus,
            fold,
            normalize,
            measuring: normalize,
            render,
            block: Vec::new(),
            done: 0,
            gain: 1.0,
            peak: 0.0,
            meter,
            enc: Some(enc),
            integer: opts.bit_depth != craft_audio::BitDepth::Float32,
            reads,
            failed: None,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn range(&self) -> Range {
        self.range
    }

    /// How far along the bounce is, from 0 to 1.
    pub fn progress(&self) -> f32 {
        let pass = (self.done as f64 / self.range.len().max(1) as f64).min(1.0) as f32;
        match (self.normalize, self.measuring) {
            (false, _) => pass,
            (true, true) => pass / 2.0,
            (true, false) => 0.5 + pass / 2.0,
        }
    }

    /// Renders blocks until `more` returns false (at least one per call). Returns the finished
    /// bounce once its file is complete. After an error every later call returns that error.
    pub fn step(&mut self, more: impl FnMut() -> bool) -> Result<Option<Bounced>> {
        if let Some(err) = &self.failed {
            return Err(err.clone());
        }
        let out = self.render_blocks(more);
        if let Err(err) = &out {
            self.failed = Some(err.clone());
        }
        out
    }

    fn render_blocks(&mut self, mut more: impl FnMut() -> bool) -> Result<Option<Bounced>> {
        loop {
            match self.render.next_block(&self.session) {
                Some((chunk, n)) => {
                    fill(&mut self.block, chunk, n, self.fold, self.gain);
                    // Over what was rendered, not only the range: a plugin's latency flush reads past
                    // its end, and those samples shape the audio inside it.
                    if soundcraft_mix::read_failures_since(&self.session, self.render.rendered(), &self.reads) > 0 {
                        return Err(EngineError::Io(format!("{}: a streamed source could not be read", self.path.display())));
                    }
                    self.done += n;
                    if !self.measuring {
                        // The encoder clips an integer file to full scale and maps a float file's NaN to 0 and
                        // infinities to +-1, so the report must describe what it writes.
                        for v in self.block.iter_mut().flatten() {
                            *v = if v.is_nan() {
                                0.0
                            } else if self.integer || v.is_infinite() {
                                v.clamp(-1.0, 1.0)
                            } else {
                                *v
                            };
                        }
                    }
                    self.peak = self.peak.max(soundcraft_dsp::offline::peak(&self.block));
                    if !self.measuring {
                        self.meter.process(&self.block, n);
                        if let Some(enc) = &mut self.enc {
                            enc.write(&self.block, n).map_err(|err| EngineError::Io(format!("{}: {err}", self.path.display())))?;
                        }
                    }
                }
                None if self.measuring => {
                    self.gain = if self.peak > 0.0 { soundcraft_dsp::db_to_gain(-0.1) / self.peak } else { 1.0 };
                    self.peak = 0.0;
                    self.done = 0;
                    self.measuring = false;
                    self.render = soundcraft_mix::RangeRender::new(&self.session, self.bus, self.range, 1024);
                }
                None => return self.finish().map(Some),
            }
            if !more() {
                return Ok(None);
            }
        }
    }

    /// Renders the whole bounce (see [`Bounce::step`]).
    pub fn run(mut self) -> Result<Bounced> {
        loop {
            if let Some(done) = self.step(|| true)? {
                return Ok(done);
            }
        }
    }

    fn finish(&mut self) -> Result<Bounced> {
        let bytes = match self.enc.take() {
            Some(enc) => enc.finish().map_err(|err| EngineError::Io(format!("{}: {err}", self.path.display())))?.complete(&self.part, &self.path)?,
            None => 0,
        };
        Ok(Bounced {
            bytes,
            peak_db: soundcraft_dsp::gain_to_db(self.peak),
            lufs: self.meter.integrated_lufs(),
            true_peak_db: self.meter.true_peak_db(),
        })
    }
}

impl Drop for Bounce {
    /// Removes the part file unless the bounce completed (which renamed it).
    fn drop(&mut self) {
        drop(self.enc.take());
        let _ = std::fs::remove_file(&self.part);
    }
}

/// Where a bounce is written: its part file, or memory in the browser, which has no file system.
enum Out {
    File(std::io::BufWriter<std::fs::File>),
    Memory(std::io::Cursor<Vec<u8>>),
}

impl Out {
    fn create(part: &Path) -> std::io::Result<Out> {
        if cfg!(target_arch = "wasm32") {
            return Ok(Out::Memory(std::io::Cursor::new(Vec::new())));
        }
        Ok(Out::File(std::io::BufWriter::with_capacity(1 << 20, create_new(part)?)))
    }

    /// Puts the finished file at `path` and returns its size: the part file is synced and renamed
    /// over it; in the browser the bytes are delivered ([`write_file`]).
    fn complete(self, part: &Path, path: &Path) -> Result<u64> {
        match self {
            Out::File(out) => {
                let mut len = 0;
                let synced = out.into_inner().map_err(std::io::IntoInnerError::into_error).and_then(|f| {
                    f.sync_all()?;
                    len = f.metadata()?.len();
                    Ok(())
                });
                replace_with(part, path, synced).map(|()| len)
            }
            Out::Memory(m) => {
                let bytes = m.into_inner();
                write_file(&path.to_string_lossy(), &bytes)?;
                Ok(bytes.len() as u64)
            }
        }
    }
}

impl std::io::Write for Out {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Out::File(f) => f.write(buf),
            Out::Memory(m) => {
                // A long bounce may not fit in the browser's memory: fail instead of aborting.
                let end = usize::try_from(m.position()).unwrap_or(usize::MAX).saturating_add(buf.len());
                let v = m.get_mut();
                v.try_reserve(end.saturating_sub(v.len())).map_err(|_| std::io::ErrorKind::OutOfMemory)?;
                m.write(buf)
            }
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Out::File(f) => f.flush(),
            Out::Memory(_) => Ok(()),
        }
    }
}

impl std::io::Seek for Out {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        match self {
            Out::File(f) => f.seek(pos),
            Out::Memory(m) => m.seek(pos),
        }
    }
}

const MAX_BOUNCE_SECS: f64 = 4.0 * 3600.0;

/// The format, channel count and fold-down source of a bounce of the main mix or `bus`: every
/// channel (a mono or stereo main mix as stereo), or an ITU stereo fold-down of a surround source
/// when `fold_stereo`.
fn bounce_layout(s: &Session, bus: Option<BusId>, fold_stereo: bool) -> (ChannelFormat, usize, Option<ChannelFormat>) {
    let nch = soundcraft_mix::source_channels(s, bus);
    let fmt = match bus {
        Some(id) => s.bus(id).map_or(ChannelFormat::Stereo, |b| b.format),
        None if nch <= 2 => ChannelFormat::Stereo,
        None => s.main_format(),
    };
    if fold_stereo && nch > 2 { (ChannelFormat::Stereo, 2, Some(fmt)) } else { (fmt, nch, None) }
}

/// The first `n` frames of `chunk`, folded down from `fold` when set and scaled by `gain`.
fn fill(block: &mut Vec<Vec<f32>>, chunk: &[Vec<f32>], n: usize, fold: Option<ChannelFormat>, gain: f32) {
    let folded = fold.map(|from| soundcraft_mix::fold_down_stereo(from, chunk));
    let src = folded.as_deref().unwrap_or(chunk);
    block.resize_with(src.len(), Vec::new);
    for (d, c) in block.iter_mut().zip(src) {
        d.clear();
        d.extend(c.iter().take(n).map(|v| v * gain));
    }
}

/// Bounce one file per audio/instrument track (each soloed, so its sends and auxes are included)
/// into `dir`. Returns the written paths.
pub fn bounce_stems(e: &Engine, dir: &str, r: Range, opts: &EncodeOptions) -> Result<Vec<String>> {
    bounce_stems_with(e, dir, r, opts, false)
}

/// [`bounce_stems`] in the main format, or folded down to stereo when `fold_stereo`.
pub fn bounce_stems_with(e: &Engine, dir: &str, r: Range, opts: &EncodeOptions, fold_stereo: bool) -> Result<Vec<String>> {
    let s = e.session();
    if r.len() > s.sample_rate.samples(MAX_BOUNCE_SECS) {
        return Err(EngineError::BadParams("file.bounce_stems".into(), "bounces are limited to 4 hours".into()));
    }
    make_dir(dir)?;
    let ext = opts.format.extension();
    let mut out = Vec::new();
    let stems: Vec<(TrackId, String)> = s
        .tracks
        .iter()
        .filter(|t| matches!(t.kind, TrackKind::Audio | TrackKind::Instrument | TrackKind::Midi) && !t.inactive && !t.mixer.mute)
        .map(|t| (t.id, t.name.clone()))
        .collect();
    for (id, name) in stems {
        let mut solo = s.clone();
        for t in &mut solo.tracks {
            t.mixer.solo = t.id == id;
        }
        // A pre-fader send keeps sending when its track is soloed out, so another track's
        // send would put its signal into this stem through a shared return. Clearing the
        // slots (rather than muting them) cannot be undone by a send-mute lane. An aux or
        // folder the solo leaves sounding (fed by the stem's track, or Solo Safe) is the
        // stem's own effects chain and keeps its sends; one the solo mutes is cleared too,
        // as it can make sound of its own.
        let cleared: Vec<TrackId> = solo
            .tracks
            .iter()
            .filter(|t| t.id != id)
            .filter(|t| match t.kind {
                TrackKind::Audio | TrackKind::Instrument | TrackKind::Midi => true,
                TrackKind::Aux | TrackKind::Folder => soundcraft_mix::solo_mutes(&solo, t),
                _ => false,
            })
            .map(|t| t.id)
            .collect();
        for t in solo.tracks.iter_mut().filter(|t| cleared.contains(&t.id)) {
            t.mixer.sends.iter_mut().for_each(|slot| *slot = None);
        }
        let path = Path::new(dir).join(format!("{} - {}.{ext}", sanitize_name(&s.name), sanitize_name(&name)));
        Bounce::new(Arc::new(solo), &path, r, opts, None, false, fold_stereo)?.run()?;
        out.push(path.to_string_lossy().into_owned());
    }
    Ok(out)
}

impl From<StripNames> for soundcraft_model::AutoName {
    fn from(n: StripNames) -> Self {
        Self { name: n.name, number: n.number, zeros: n.zeros, suffix: n.suffix, id: 0 }
    }
}

/// Write each clip as a WAV file named after it into `dir` (in the browser, delivered by name
/// through [`write_file`]). Returns how many were written.
pub fn export_clips(e: &Engine, ids: &[soundcraft_model::ClipId], dir: &str) -> Result<usize> {
    let s = e.session();
    make_dir(dir)?;
    let mut names = ClipNames::default();
    for id in ids {
        let Some((t, c)) = s.find_clip(*id) else { continue };
        let audio = render_track_checked(s, t, c.range(), &c.name, soundcraft_mix::render_clips)?;
        let buf = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: audio };
        let bytes = craft_audio::encode(&buf, &EncodeOptions::default()).map_err(|err| EngineError::Io(err.to_string()))?;
        let stem = sanitize_name(&c.name);
        if cfg!(target_arch = "wasm32") {
            let path = clip_file(dir, &stem, &mut names, Path::exists)?;
            write_file(&path.to_string_lossy(), &bytes)?;
            continue;
        }
        // The name is taken by creating the file, so whatever entry already has it (a link
        // to elsewhere included) is left alone rather than written through. An occupied name is
        // taken whatever it is (a link whose target is outside the write root too): it is only
        // looked at, never resolved, so the root check does not stop the search for a free name.
        // The folder itself was checked above.
        let (mut file, path) = loop {
            let path = clip_file(dir, &stem, &mut names, |p| std::fs::symlink_metadata(p).is_ok())?;
            crate::file_access::check_write(&path).map_err(EngineError::Io)?;
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(f) => break (f, path),
                // taken since it was looked at: `names` has it now, so the next name is tried
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(EngineError::Io(format!("{}: {err}", path.display()))),
            }
        };
        std::io::Write::write_all(&mut file, &bytes).map_err(|err| EngineError::Io(format!("{}: {err}", path.display())))?;
    }
    Ok(names.taken.len())
}

/// The files an export has named so far, and for each name the suffix to try next, so a run of
/// same-named clips doesn't count up from 2 again for every clip.
#[derive(Default)]
struct ClipNames {
    taken: std::collections::HashSet<PathBuf>,
    next: std::collections::HashMap<String, u32>,
}

/// The first of `<stem>.wav`, `<stem>-2.wav`, … in `dir` that is neither `on_disk` nor already
/// named by this export, recorded in `names`: the browser has no disk to look at, so same-named
/// clips are kept apart by `names`.
fn clip_file(dir: &str, stem: &str, names: &mut ClipNames, on_disk: impl Fn(&Path) -> bool) -> Result<PathBuf> {
    let file = |k: u32| Path::new(dir).join(if k < 2 { format!("{stem}.wav") } else { format!("{stem}-{k}.wav") });
    let mut k = names.next.get(stem).copied().unwrap_or(1);
    let mut path = file(k);
    while on_disk(&path) || names.taken.contains(&path) {
        k = k.saturating_add(1);
        if k > 10_000 {
            return Err(EngineError::Io(format!("{dir}: too many files named {stem}")));
        }
        path = file(k);
    }
    names.next.insert(stem.to_owned(), k.saturating_add(1));
    names.taken.insert(path.clone());
    Ok(path)
}

/// Write `session` to `path`; returns the session with updated media paths, the number of audio
/// files written and the final path.
fn write_session(session: &Session, path: &str, overwrite: bool) -> Result<(Session, usize, PathBuf)> {
    use std::collections::{HashMap, HashSet};
    let p = session_file(path);
    // Before any audio is written: a session saved outside the write root changes nothing.
    crate::file_access::check_write(&p).map_err(EngineError::Io)?;
    let dir = p.parent().map(Path::to_path_buf).unwrap_or_default();
    let audio_dir = dir.join("Audio Files");
    let mut s = session.clone();
    let from = s.folder.clone();
    let same_dir = from.as_deref().is_some_and(|f| same_path(f, &dir));
    // A file can stay put for all the sources that name it, unless their audio differs.
    let shared_paths: Vec<bool> = {
        let mut audio_by_path: HashMap<&str, HashSet<Option<*const SourceAudio>>> = HashMap::new();
        for src in &s.sources {
            audio_by_path.entry(&src.path).or_default().insert(s.pool.get(src.id).map(Arc::as_ptr));
        }
        s.sources.iter().map(|src| audio_by_path.get(src.path.as_str()).is_some_and(|a| a.len() > 1)).collect()
    };
    // Files for audio in this save: sources playing the same audio share one. The files still to
    // write (their stem, audio and the sources naming them) are written once the size is checked.
    let mut files: HashMap<*const SourceAudio, String> = HashMap::new();
    let mut queued: HashMap<*const SourceAudio, usize> = HashMap::new();
    let mut pending: Vec<(String, Arc<SourceAudio>, Vec<usize>)> = Vec::new();
    for (i, src) in s.sources.iter_mut().enumerate() {
        if linked(src) {
            // Its file stays where it is. A path from the session's old folder still names it.
            if !same_dir
                && Path::new(&src.path).is_relative()
                && let Some(f) = &from
            {
                let original = stored_path(&src.path, &f.join("session.scraft")).map_err(EngineError::Io)?;
                src.path = original.into_os_string().into_string().map_err(|_| EngineError::Io("linked file path is not valid Unicode".into()))?;
            }
            continue;
        }
        if !same_dir
            && s.pool.get(src.id).is_none()
            && Path::new(&src.path).is_relative()
            && let Some(f) = &from
        {
            src.path = f.join(&src.path).to_string_lossy().into_owned();
        }
        let exists_rel = same_dir && !Path::new(&src.path).is_absolute() && file_found(dir.join(&src.path));
        let shared = shared_paths.get(i).copied().unwrap_or(false);
        if exists_rel && !src.unsaved && !shared {
            continue;
        }
        let in_folder = Path::new(&src.path).strip_prefix(&audio_dir).ok().and_then(Path::to_str).map(str::to_string);
        if let Some(f) = in_folder.filter(|_| !src.unsaved && file_found(&src.path)) {
            src.path = format!("Audio Files/{f}");
            continue;
        }
        let Some(audio) = s.pool.get(src.id) else { continue };
        // The file written below isn't the one this was the digest of.
        src.reference.digest = None;
        if let Some(path) = files.get(&Arc::as_ptr(audio)) {
            src.path.clone_from(path);
            src.unsaved = false;
            src.format = FileFormat::Wav;
            continue;
        }
        if let Some((stem, _, sources)) = queued.get(&Arc::as_ptr(audio)).and_then(|&k| pending.get_mut(k)) {
            // As long as any name the file can get, so the size checked is an upper bound.
            src.path = format!("Audio Files/{stem}_9999.wav");
            src.unsaved = false;
            src.format = FileFormat::Wav;
            sources.push(i);
            continue;
        }
        let mut stem = sanitize_name(&src.name);
        if overwrite {
            // One file per source id so autosaves never collide or pile up.
            // (With only an automation write root, `file_found` cannot read an existing file, so each save
            // writes a new numbered WAV: reuse never reads a file the roots do not allow, which keeps a save
            // from revealing whether an unreadable file matches the audio.)
            stem = format!("{stem}_{}", src.id.0);
            if file_found(audio_dir.join(format!("{stem}.wav"))) {
                src.path = format!("Audio Files/{stem}.wav");
                src.unsaved = false;
                files.insert(Arc::as_ptr(audio), src.path.clone());
                continue;
            }
        }
        src.path = format!("Audio Files/{stem}_9999.wav");
        src.unsaved = false;
        src.format = FileFormat::Wav;
        queued.insert(Arc::as_ptr(audio), pending.len());
        pending.push((stem, Arc::clone(audio), vec![i]));
    }
    s.folder = Some(dir.clone());
    if !overwrite && let Some(stem) = p.file_stem().and_then(OsStr::to_str) {
        s.name = stem.to_string();
    }
    // Before any audio is written: a session too large to open again is not saved (#892). With no
    // audio to write, the text checked is the text saved.
    let checked = if pending.is_empty() {
        let label = p.display().to_string();
        let text = craft_scraft_format::write_session_named(&s, &label, session_limit()).map_err(|error| EngineError::Io(error.to_string()))?;
        Some(text)
    } else {
        let size = craft_scraft_format::session_json_len(&s).map_err(|error| EngineError::Io(error.to_string()))?;
        session_size(p.display(), size, true)?;
        None
    };
    let mut written = 0;
    for (stem, audio, sources) in &pending {
        make_dir(&audio_dir)?;
        let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32);
        let audio = soundcraft_mix::whole(audio).map_err(EngineError::Io)?;
        let bytes = craft_audio::encode(&audio.buffer, &opts).map_err(|err| EngineError::Io(err.to_string()))?;
        let (name, new) = store_wav(&audio_dir, stem, &bytes)?;
        for &i in sources {
            if let Some(src) = s.sources.get_mut(i) {
                src.path = format!("Audio Files/{name}");
            }
        }
        written += usize::from(new);
    }
    if written > 0 {
        sync_dir(&audio_dir);
    }
    let text = match checked {
        Some(text) => text,
        None => {
            let label = p.display().to_string();
            craft_scraft_format::write_session_named(&s, &label, session_limit()).map_err(|error| EngineError::Io(error.to_string()))?
        }
    };
    make_dir(&dir)?;
    // Atomic-ish write: temp file then rename.
    let tmp = p.with_extension("scraft.tmp");
    if !overwrite && read_file(&p).is_ok_and(|old| old != text.as_bytes()) {
        back_up(&p);
    }
    replace_file(&tmp, &p, text.as_bytes())?;
    Ok((s, written, p))
}

/// Write `bytes` to `tmp`, flush it to disk and rename it over `file`, so `file` holds either the
/// old or the new contents, never a mix.
pub fn replace_file(tmp: &Path, file: &Path, bytes: &[u8]) -> Result<()> {
    crate::file_access::check_write(file).map_err(EngineError::Io)?;
    crate::file_access::check_write(tmp).map_err(EngineError::Io)?;
    replace_with(tmp, file, write_synced(tmp, bytes))
}

/// Renames `tmp` over `file` once it is `written`, or removes it when writing or renaming failed.
/// The caller has checked both paths ([`crate::file_access::check_write`]).
fn replace_with(tmp: &Path, file: &Path, written: std::io::Result<()>) -> Result<()> {
    if let Err(err) = written.and_then(|()| std::fs::rename(tmp, file)) {
        let _ = std::fs::remove_file(tmp);
        return Err(EngineError::Io(format!("{}: {err}", file.display())));
    }
    sync_dir(file.parent().unwrap_or(Path::new("")));
    Ok(())
}

fn sync_dir(dir: &Path) {
    let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
    let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
}

fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = create_new(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// Creates `path` as a new file. A leftover of that name (a part file from an interrupted write)
/// is removed first, but an existing entry is never opened: a link planted at a predictable name
/// in the destination folder can't redirect the write elsewhere.
fn create_new(path: &Path) -> std::io::Result<std::fs::File> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    std::fs::OpenOptions::new().write(true).create_new(true).open(path)
}

/// Copies `from` to `to`, which must not exist yet; an existing entry, even a link, is never followed.
fn copy_new(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut src = std::fs::File::open(from)?;
    let mut dst = std::fs::OpenOptions::new().write(true).create_new(true).open(to)?;
    if let Err(err) = std::io::copy(&mut src, &mut dst) {
        #[cfg(not(target_arch = "wasm32"))]
        drop(dst);
        let _ = std::fs::remove_file(to);
        return Err(err);
    }
    Ok(())
}

/// Copy the session file about to be replaced to `Backups/<name> backup <n>.<ext>`, keeping the
/// newest ten.
fn back_up(file: &Path) {
    let (Some(dir), Some(stem), Some(ext)) = (file.parent(), file.file_stem().and_then(OsStr::to_str), file.extension().and_then(OsStr::to_str))
    else {
        return;
    };
    let backups = dir.join("Backups");
    if let Err(err) = crate::file_access::check_write(&backups) {
        log::warn!("no backup of {}: {err}", file.display());
        return;
    }
    let prefix = format!("{stem} backup ");
    let suffix = format!(".{ext}");
    let numbers: Vec<u32> = std::fs::read_dir(&backups)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|f| f.file_name().to_str()?.strip_prefix(&prefix)?.strip_suffix(&suffix)?.parse().ok())
        .collect();
    let Some(next) = numbers.iter().max().map_or(Some(1), |n| n.checked_add(1)) else {
        log::warn!("no backup of {}: backup numbers are exhausted", file.display());
        return;
    };
    let dest = backups.join(format!("{prefix}{next}{suffix}"));
    if let Err(err) = crate::file_access::check_write(&dest) {
        log::warn!("no backup of {}: {err}", file.display());
        return;
    }
    if let Err(err) = std::fs::create_dir_all(&backups).and_then(|()| copy_new(file, &dest)) {
        log::warn!("no backup of {}: {err}", file.display());
        return;
    }
    for n in numbers.into_iter().filter(|n| n.saturating_add(10) <= next) {
        let _ = std::fs::remove_file(backups.join(format!("{prefix}{n}{suffix}")));
    }
}

/// The file a session saved to `path` goes to: `path`, with `.scraft` added when it has no
/// extension and isn't an existing file.
pub fn session_file(path: &str) -> PathBuf {
    let p = PathBuf::from(path);
    // Only a path the write root allows is probed, so a refused one can't be used to test for files.
    let is_file = crate::file_access::check_write(&p).is_ok() && p.is_file();
    if p.extension().is_none() && !is_file { p.with_extension(soundcraft_model::SESSION_EXTENSION) } else { p }
}

/// True when `command` would write a session over the existing `file`. Save, Save As and Save
/// Copy In may write the open session's own file; other commands never ask.
pub fn replaces(e: &Engine, command: &str, file: &Path) -> bool {
    match command {
        "session.save" | "session.save_as" | "session.save_copy" => {
            file.exists() && !e.path.as_deref().is_some_and(|own| same_path(Path::new(own), file))
        }
        "session.save_template" | "file.export_selected_tracks_as_session" | "file.export_session_text" => file.exists(),
        _ => false,
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    let full = |p: &Path| if p.as_os_str().is_empty() { Path::new(".").canonicalize() } else { p.canonicalize() };
    a == b || matches!((full(a), full(b)), (Ok(x), Ok(y)) if x == y)
}

/// Store `bytes` as the first of `<stem>.wav`, `<stem>_01.wav`, … in `dir` that is free or already
/// holds exactly these bytes, so saving never replaces audio; returns the name and whether it was
/// written. Where the automation roots allow writing in `dir` but not reading (only a write root),
/// an existing file is never compared, so each save writes a new numbered WAV.
fn store_wav(dir: &Path, stem: &str, bytes: &[u8]) -> Result<(String, bool)> {
    use std::io::Write;
    for k in 0..10_000u32 {
        let name = if k == 0 { format!("{stem}.wav") } else { format!("{stem}_{k:02}.wav") };
        let path = dir.join(&name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                if let Err(err) = f.write_all(bytes).and_then(|()| f.sync_all()) {
                    let _ = std::fs::remove_file(&path);
                    return Err(EngineError::Io(format!("{}: {err}", path.display())));
                }
                return Ok((name, true));
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                // Reused only when it may be read: whether it equals the audio must not be
                // learnt about a file the roots allow writing beside but not reading.
                if crate::file_access::check_read(&path).is_ok()
                    && std::fs::metadata(&path).is_ok_and(|m| m.len() == bytes.len() as u64)
                    && std::fs::read(&path).is_ok_and(|b| b == bytes)
                {
                    return Ok((name, false));
                }
            }
            Err(err) => return Err(EngineError::Io(format!("{}: {err}", path.display()))),
        }
    }
    Err(EngineError::Io(format!("{}: no free file name for {stem}", dir.display())))
}

/// Audio files decoded so far, by path: a session may name one file thousands of times.
/// The one name of the file at `p` (links followed), so the same file named two ways is read once.
pub(crate) fn file_key(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Hands a finished file (name, bytes) to the person on a host without a filesystem: the web app
/// installs one that starts a download. Native builds write files and never install it.
pub type DeliverHook = fn(&str, &[u8]) -> std::result::Result<(), String>;

static DELIVER: std::sync::OnceLock<DeliverHook> = std::sync::OnceLock::new();

/// Install the delivery hook (once, at start-up of the web app).
pub fn set_deliver(h: DeliverHook) {
    let _ = DELIVER.set(h);
}

/// Delete the file at `path`, which must be inside the automation write root when there is one.
/// Errors name the file.
pub(crate) fn remove_file(path: &Path) -> Result<()> {
    crate::file_access::check_write(path).map_err(EngineError::Io)?;
    std::fs::remove_file(path).map_err(|err| EngineError::Io(format!("{}: {err}", path.display())))
}

/// `path` resolved (`..`, links and, where the file system ignores case, its spelling on disk), or
/// as spelled when it can't be, so that two spellings of one file compare equal.
pub(crate) fn resolved(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Write one output file: to `path` natively; in the browser, delivered under its file name.
/// Without this, every export on the web failed with «operation not supported on this platform».
pub fn write_file(path: &str, bytes: &[u8]) -> Result<()> {
    if cfg!(target_arch = "wasm32") {
        let deliver = DELIVER.get().ok_or_else(|| EngineError::Io("saving files is not available in this build".into()))?;
        let name = Path::new(path).file_name().and_then(OsStr::to_str).filter(|n| !n.is_empty()).unwrap_or("Untitled");
        return deliver(name, bytes).map_err(EngineError::Io);
    }
    crate::file_access::check_write(path).map_err(EngineError::Io)?;
    // Follow existing symlinks, and refuse dangling links even without automation roots.
    let named = Path::new(path);
    let path = match std::fs::symlink_metadata(named) {
        Ok(m) if m.file_type().is_symlink() => std::fs::canonicalize(named).map_err(|err| EngineError::Io(format!("{path}: {err}")))?,
        Ok(_) => named.to_path_buf(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => named.to_path_buf(),
        Err(err) => return Err(EngineError::Io(format!("{path}: {err}"))),
    };
    crate::file_access::check_write(&path).map_err(EngineError::Io)?;
    let metadata = match std::fs::metadata(&path) {
        Ok(m) if m.is_file() => Some(m),
        Ok(_) => return Err(EngineError::Io(format!("{}: not a regular file", path.display()))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(EngineError::Io(format!("{}: {err}", path.display()))),
    };
    let err = |err: std::io::Error| EngineError::Io(format!("{}: {err}", path.display()));
    if metadata.as_ref().is_some_and(|m| m.permissions().readonly()) {
        return Err(err(std::io::ErrorKind::PermissionDenied.into()));
    }
    write_export_checked(&path, bytes).map_err(err)
}

/// [`write_file`] for a small document that must never be left half written: the bytes go to a
/// synced file beside `path`, which then replaces it, so a failed write keeps the old file whole.
/// A link at `path` is followed, as [`write_file`] follows it; a folder or a read-only file there
/// is refused. A file it replaces keeps its permissions: on Unix its group and mode (a new file is
/// created private), and on Linux its access control list and security label; on Windows its
/// access list and attributes. If they can't be kept, the old file stays. Other Unix systems keep
/// access lists where no safe interface reaches them, so there a file is replaced in place by
/// [`write_in_place`], which keeps it the same file.
pub fn write_file_replacing(path: &str, bytes: &[u8]) -> Result<()> {
    if cfg!(target_arch = "wasm32") {
        return write_file(path, bytes);
    }
    crate::file_access::check_write(path).map_err(EngineError::Io)?;
    let file = followed_link(Path::new(path))?;
    let replaced = match std::fs::metadata(&file) {
        Ok(m) if !m.is_file() => return Err(EngineError::Io(format!("{}: not a regular file", file.display()))),
        Ok(m) if m.permissions().readonly() => {
            return Err(EngineError::Io(format!("{}: {}", file.display(), std::io::Error::from(std::io::ErrorKind::PermissionDenied))));
        }
        Ok(m) => Some(m),
        Err(_) => None,
    };
    #[cfg(all(unix, not(target_os = "linux")))]
    if replaced.is_some() {
        return write_in_place(&file, bytes, std::io::Write::write_all);
    }
    // A copy an interrupted in-place save left beside a preset that is gone guards nothing now; it
    // goes before a new file could take the old one's place.
    if replaced.is_none() {
        discard_saving_copy(&file)?;
    }
    for tmp in temp_names(&file) {
        crate::file_access::check_write(&tmp).map_err(EngineError::Io)?;
        // Only a name nothing holds yet is used; an entry already there, even a link, is never
        // opened or removed. Only the file this save made is cleaned up.
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        // The file being replaced may be private: the new one starts private and only takes the
        // old file's permissions before anything is written to it.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut f = match options.open(&tmp) {
            Ok(f) => f,
            Err(err) if matches!(err.kind(), std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::PermissionDenied) && tmp.exists() => continue,
            Err(err) => return Err(EngineError::Io(format!("{}: {err}", tmp.display()))),
        };
        // If the old file's permissions can't be given to the new one, the old file is kept.
        let kept = keep_permissions(&f, &file, replaced.as_ref());
        let written = kept.and_then(|()| std::io::Write::write_all(&mut f, bytes)).and_then(|()| f.sync_all());
        drop(f);
        swap_in(&tmp, &file, written, replaced.is_some())?;
        // The file a copy beside it guarded has just been replaced by another. The new file is in place, so a
        // copy that can't be removed doesn't make this save a failure; a later save or load settles it.
        let _ = discard_saving_copy(&file);
        return Ok(());
    }
    Err(EngineError::Io(format!("{}: no free name to write the new file through", file.display())))
}

/// Puts the `written` file `tmp` in place of `file`. On Windows a file being replaced is swapped
/// with `ReplaceFile`, which gives the new file the old one's access list and attributes; a plain
/// rename would give it the folder's.
#[cfg(windows)]
fn swap_in(tmp: &Path, file: &Path, written: std::io::Result<()>, replacing: bool) -> Result<()> {
    if !replacing {
        return replace_with(tmp, file, written);
    }
    let failed = |err: &dyn std::fmt::Display| EngineError::Io(format!("{}: {err}", file.display()));
    if let Err(err) = written {
        let _ = std::fs::remove_file(tmp);
        return Err(failed(&err));
    }
    // The old file is moved to a free name beside it rather than deleted, so a swap that fails
    // halfway can put it back.
    let Some(backup) = temp_names(file).find(|name| name != tmp && std::fs::symlink_metadata(name).is_err()) else {
        let _ = std::fs::remove_file(tmp);
        return Err(failed(&"no free name to keep the old file under"));
    };
    if let Err(err) = swap_files(file, tmp, &backup) {
        settle_failed_swap(file, tmp, &backup);
        return Err(failed(&err));
    }
    let _ = std::fs::remove_file(&backup);
    sync_dir(file.parent().unwrap_or(Path::new("")));
    Ok(())
}

/// `ReplaceFile` with verbatim paths, so a path longer than `MAX_PATH` that std handles also
/// works here. The three files share a folder, which is resolved once.
#[cfg(windows)]
fn swap_files(file: &Path, tmp: &Path, backup: &Path) -> std::io::Result<()> {
    let parent = file.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let dir = std::fs::canonicalize(parent)?;
    let full = |path: &Path| {
        path.file_name()
            .map(|name| dir.join(name))
            .and_then(|p| p.into_os_string().into_string().ok())
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "the file name is not valid Unicode"))
    };
    let (old, new, aside) = (full(file)?, full(tmp)?, full(backup)?);
    winsafe::ReplaceFile(&old, &new, Some(&aside), winsafe::co::REPLACEFILE::default()).map_err(|err| std::io::Error::other(err.to_string()))
}

/// After a failed `ReplaceFile`, makes sure a preset is still under `file`'s name. If the old file
/// is there, the new one is dropped. If it was moved aside, it is moved back. If neither is there,
/// the new file holds the only copy, and it takes the name.
#[cfg(windows)]
fn settle_failed_swap(file: &Path, tmp: &Path, backup: &Path) {
    let present = |path: &Path| std::fs::symlink_metadata(path).is_ok();
    if present(file) || (present(backup) && std::fs::rename(backup, file).is_ok()) {
        let _ = std::fs::remove_file(tmp);
    } else {
        let _ = std::fs::rename(tmp, file);
    }
}

#[cfg(not(windows))]
fn swap_in(tmp: &Path, file: &Path, written: std::io::Result<()>, _replacing: bool) -> Result<()> {
    replace_with(tmp, file, written)
}

/// Gives the file [`write_file_replacing`] writes the group and mode of the file `old` it
/// replaces, and on Linux its access control list and security label. If the group can't be
/// given, the new file grants that group nothing rather than handing the old group's access to
/// another. Set-id and sticky bits are not carried over. On Windows the one flag permissions
/// carry, read-only, is refused before, and the swap keeps the rest.
#[cfg(unix)]
fn keep_permissions(file: &std::fs::File, old: &Path, replaced: Option<&std::fs::Metadata>) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    let Some(held) = replaced else { return Ok(()) };
    let mut mode = held.mode() & 0o777;
    let same_group = file.metadata()?.gid() == held.gid() || std::os::unix::fs::fchown(file, None, Some(held.gid())).is_ok();
    if !same_group {
        mode &= !0o070;
    }
    file.set_permissions(std::fs::Permissions::from_mode(mode))?;
    keep_access_rules(file, old, same_group)
}

#[cfg(not(unix))]
fn keep_permissions(_file: &std::fs::File, _old: &Path, _replaced: Option<&std::fs::Metadata>) -> std::io::Result<()> {
    Ok(())
}

/// Linux keeps access rules finer than the mode in extended attributes: an access control list
/// (POSIX or NFSv4) and a security label. Each one the old file has is given to the new file
/// unless it already has the same. If it can't be, the save fails and the old file stays.
#[cfg(target_os = "linux")]
fn keep_access_rules(file: &std::fs::File, old: &Path, same_group: bool) -> std::io::Result<()> {
    use rustix::io::Errno;
    const RULES: [&str; 3] = ["system.posix_acl_access", "system.nfs4_acl", "security.selinux"];
    // An extended attribute holds at most 64 KiB on Linux.
    let (mut held, mut ours) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    for name in RULES {
        let len = match rustix::fs::getxattr(old, name, &mut held[..]) {
            Ok(len) => len,
            Err(err) if err == Errno::NODATA || err == Errno::NOTSUP => continue,
            Err(err) => return Err(err.into()),
        };
        let rule = &held[..len];
        if matches!(rustix::fs::fgetxattr(file, name, &mut ours[..]), Ok(n) if &ours[..n] == rule) {
            continue;
        }
        // The list's group entry is for the file's group: on another group it would grant
        // that group the old one's access.
        if !same_group && name == "system.posix_acl_access" {
            return Err(std::io::Error::other("the file's group can't be kept, and its access list depends on it"));
        }
        rustix::fs::fsetxattr(file, name, rule, rustix::fs::XattrFlags::empty())?;
    }
    Ok(())
}

/// Other Unix systems replace a file in place ([`write_in_place`]), so it keeps its access rules
/// and only a new file, which has none to copy, comes here.
#[cfg(all(unix, not(target_os = "linux")))]
fn keep_access_rules(_file: &std::fs::File, _old: &Path, _same_group: bool) -> std::io::Result<()> {
    Ok(())
}

/// Writes `bytes` over `file` in place, so it stays the same file with every access rule it has.
/// The old contents, with the new ones and which file they are for, are first written to a private
/// file beside it, synced, and only then renamed to [`saving_backup`]; the copy is removed once the
/// new contents are synced. So whenever that name holds a copy, it is whole, and the file itself
/// may be cut short: if this process stops mid-write, the next open ([`recover_interrupted_save`])
/// or save puts the old contents back, unless the file is by then another or holds either whole
/// version. If the write fails they are written back at once and the copy removed; if even that fails,
/// the copy is kept and the error names it. The file is locked while it is written, so two saves
/// of it can't mix, and it ends at the last byte written. `write` puts the new bytes in the opened
/// file.
#[cfg(all(unix, any(test, not(target_os = "linux"))))]
pub(crate) fn write_in_place(file: &Path, bytes: &[u8], write: impl Fn(&mut std::fs::File, &[u8]) -> std::io::Result<()>) -> Result<()> {
    use std::io::{Read as _, Seek as _, Write as _};
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
    let failed = |err: &dyn std::fmt::Display| EngineError::Io(format!("{}: {err}", file.display()));
    // The old contents are read to keep a copy of them, so reading the file must be allowed too.
    crate::file_access::check_read(file).map_err(EngineError::Io)?;
    // Same checks as `write_export_checked`: only this one regular file is written, never another
    // name of it through a hard link (#1359).
    let opened = std::fs::OpenOptions::new().read(true).write(true).open(file).and_then(|f| {
        let m = f.metadata()?;
        if !m.is_file() {
            return Err(std::io::Error::other("not a regular file"));
        }
        if m.nlink() > 1 {
            return Err(hard_link_export_error());
        }
        Ok(f)
    });
    let mut target = opened.map_err(|err| failed(&err))?;
    // A save already writing this file is waited for by nobody: this one is refused. Where the file
    // system has no locks, the length set after the write still leaves no older bytes behind.
    if let Err(std::fs::TryLockError::WouldBlock) = target.try_lock() {
        return Err(failed(&"another save of this file is still running"));
    }
    // A save that stopped partway left the old contents beside the file: they go back first, so
    // the copy made below is of a whole file.
    restore_saving_backup(&mut target, file)?;
    target.rewind().map_err(|err| failed(&err))?;
    let mut old = Vec::new();
    target.read_to_end(&mut old).map_err(|err| failed(&err))?;
    let backup = saving_backup(file);
    crate::file_access::check_write(&backup).map_err(EngineError::Io)?;
    let held = target.metadata().map_err(|err| failed(&err))?;
    let record = encode_saving_copy(held.dev(), held.ino(), &old, bytes);
    let dir = file.parent().unwrap_or(Path::new(""));
    let mut copied = false;
    for name in temp_names(file) {
        crate::file_access::check_write(&name).map_err(EngineError::Io)?;
        match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&name) {
            Ok(mut copy) => {
                // The copy only takes the name a reopen looks for once it is whole and synced. A
                // rename works on every file system a save can write to, unlike a hard link; any
                // copy that was there was put back or dropped above.
                let kept = copy.write_all(&record).and_then(|()| copy.sync_all()).and_then(|()| std::fs::rename(&name, &backup));
                if kept.is_err() {
                    let _ = std::fs::remove_file(&name);
                }
                kept.map_err(|err| failed(&err))?;
                copied = true;
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(failed(&err)),
        }
    }
    if !copied {
        return Err(failed(&"no free name to keep the old file under"));
    }
    sync_dir(dir);
    let drop_backup = |result: Result<()>| {
        let _ = std::fs::remove_file(&backup);
        sync_dir(dir);
        result
    };
    let rewrite = |target: &mut std::fs::File, contents: &[u8], write: &dyn Fn(&mut std::fs::File, &[u8]) -> std::io::Result<()>| {
        target.set_len(0)?;
        target.rewind()?;
        write(target, contents)?;
        // Ends the file where these bytes end, whatever else was written into it meanwhile.
        let end = target.stream_position()?;
        target.set_len(end)?;
        target.sync_all()
    };
    let Err(err) = rewrite(&mut target, bytes, &write) else {
        return drop_backup(Ok(()));
    };
    match rewrite(&mut target, &old, &|f, contents| f.write_all(contents)) {
        Ok(()) => drop_backup(Err(failed(&err))),
        Err(lost) => Err(failed(&format!("{err}; putting the old contents back failed too ({lost}), so they are kept in {}", backup.display()))),
    }
}

/// The name [`write_in_place`] keeps a whole, synced copy of a file's old contents under while it
/// writes the file. It exists only while a save runs, or after one stopped partway.
#[cfg(unix)]
fn saving_backup(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_os_string();
    name.push(".old-while-saving");
    PathBuf::from(name)
}

/// `path`, or the file it links to: a save writes through a link at the name it is given.
fn followed_link(path: &Path) -> Result<PathBuf> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => std::fs::canonicalize(path).map_err(|err| EngineError::Io(format!("{}: {err}", path.display()))),
        _ => Ok(path.to_path_buf()),
    }
}

/// What starts every copy [`write_in_place`] keeps, so a file of another kind under its name is
/// never written over a preset.
#[cfg(unix)]
const SAVING_COPY_MAGIC: &[u8] = b"soundcraft copy while saving 1\n";

/// A copy [`write_in_place`] keeps: which file it is for (device and inode, as a save in place keeps
/// them), then the file's old contents and the new ones being written.
#[cfg(all(unix, any(test, not(target_os = "linux"))))]
fn encode_saving_copy(dev: u64, ino: u64, old: &[u8], new: &[u8]) -> Vec<u8> {
    let mut record = SAVING_COPY_MAGIC.to_vec();
    record.extend_from_slice(format!("{dev} {ino} {} {}\n", old.len(), new.len()).as_bytes());
    record.extend_from_slice(old);
    record.extend_from_slice(new);
    record
}

/// Reads back [`encode_saving_copy`]: `(dev, ino, old, new)`, or `None` for anything else.
#[cfg(unix)]
fn decode_saving_copy(record: &[u8]) -> Option<(u64, u64, &[u8], &[u8])> {
    let rest = record.strip_prefix(SAVING_COPY_MAGIC)?;
    let end = rest.iter().position(|b| *b == b'\n')?;
    let fields: Vec<u64> = std::str::from_utf8(&rest[..end]).ok()?.split(' ').map(str::parse).collect::<std::result::Result<_, _>>().ok()?;
    let &[dev, ino, old_len, new_len] = fields.as_slice() else { return None };
    let body = &rest[end + 1..];
    let (old_len, new_len) = (usize::try_from(old_len).ok()?, usize::try_from(new_len).ok()?);
    if old_len.checked_add(new_len)? != body.len() {
        return None;
    }
    let (old, new) = body.split_at(old_len);
    Some((dev, ino, old, new))
}

/// Puts back a file that a save replacing it in place ([`write_in_place`]) stopped writing
/// partway, as when the app quit mid-save: the old contents the copy beside it holds are written
/// back and the copy removed. A link is followed as a save follows it. A file with no copy beside it
/// is left alone, as is one a save is still writing. Reading a file such a save may have written
/// starts here.
#[cfg(unix)]
pub(crate) fn recover_interrupted_save(path: impl AsRef<Path>) -> Result<()> {
    let named = path.as_ref();
    let file = followed_link(named)?;
    if std::fs::symlink_metadata(saving_backup(&file)).is_err() {
        return Ok(());
    }
    crate::file_access::check_write(named).map_err(EngineError::Io)?;
    crate::file_access::check_read(named).map_err(EngineError::Io)?;
    let failed = |err: &dyn std::fmt::Display| EngineError::Io(format!("{}: {err}", file.display()));
    let mut target = std::fs::OpenOptions::new().read(true).write(true).open(&file).map_err(|err| failed(&err))?;
    // The same checks as a save: only this one regular file is written back.
    let m = target.metadata().map_err(|err| failed(&err))?;
    if !m.is_file() || std::os::unix::fs::MetadataExt::nlink(&m) > 1 {
        return Err(failed(&"not a single regular file, so the copy an interrupted save kept is not put back"));
    }
    match target.try_lock() {
        // The save that made the copy is still running and removes it itself.
        Err(std::fs::TryLockError::WouldBlock) => Ok(()),
        // Where the file system has no locks, the copy is settled anyway, as a save goes ahead.
        Ok(()) | Err(std::fs::TryLockError::Error(_)) => restore_saving_backup(&mut target, &file),
    }
}

/// No save on these systems writes a file in place, so there is nothing to put back.
#[cfg(not(unix))]
pub(crate) fn recover_interrupted_save(_path: impl AsRef<Path>) -> Result<()> {
    Ok(())
}

/// Removes a copy [`write_in_place`] left beside `file` once that file has been replaced by another
/// or is gone, so the copy is never written over the new one.
#[cfg(unix)]
fn discard_saving_copy(file: &Path) -> Result<()> {
    let backup = saving_backup(file);
    match std::fs::symlink_metadata(&backup) {
        Ok(m) if m.is_file() && std::os::unix::fs::MetadataExt::nlink(&m) <= 1 => {
            // Only a copy this save made is removed: a file of the user's that has this name is left alone.
            let is_copy =
                crate::file_access::check_read(&backup).is_ok() && std::fs::read(&backup).is_ok_and(|record| decode_saving_copy(&record).is_some());
            if !is_copy {
                return Ok(());
            }
            crate::file_access::check_write(&backup).map_err(EngineError::Io)?;
            std::fs::remove_file(&backup).map_err(|err| EngineError::Io(format!("{}: {err}", backup.display())))?;
            sync_dir(file.parent().unwrap_or(Path::new("")));
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(not(unix))]
fn discard_saving_copy(_file: &Path) -> Result<()> {
    Ok(())
}

/// With `target`, the opened `file`, locked: if a copy [`write_in_place`] kept is beside it, and
/// the file is still the one it was made for and holds neither whole version, writes the old
/// contents back and syncs them. The copy is removed in every case but a refusal.
#[cfg(unix)]
fn restore_saving_backup(target: &mut std::fs::File, file: &Path) -> Result<()> {
    use std::io::{Read as _, Seek as _, Write as _};
    use std::os::unix::fs::MetadataExt as _;
    let backup = saving_backup(file);
    let failed = |err: &dyn std::fmt::Display| EngineError::Io(format!("{}: {err}", backup.display()));
    let held = match std::fs::symlink_metadata(&backup) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(failed(&err)),
    };
    // Only a plain file this save made is trusted, never a link planted under its name.
    if !held.is_file() || held.nlink() > 1 {
        return Err(failed(&"left by an interrupted save, but not a single regular file; move it away to save again"));
    }
    crate::file_access::check_read(&backup).map_err(EngineError::Io)?;
    let record = std::fs::read(&backup).map_err(|err| failed(&err))?;
    let Some((dev, ino, old, new)) = decode_saving_copy(&record) else {
        return Err(failed(&"not a copy this SoundCraft kept while saving; move it away to save again"));
    };
    let drop_copy = || {
        std::fs::remove_file(&backup).map_err(|err| failed(&err))?;
        sync_dir(file.parent().unwrap_or(Path::new("")));
        Ok(())
    };
    let now = target.metadata().map_err(|err| failed(&err))?;
    // Since replaced by another file (deleted and saved again, or saved over by rename): the copy
    // guards nothing now.
    if (now.dev(), now.ino()) != (dev, ino) {
        return drop_copy();
    }
    let mut current = Vec::new();
    target.rewind().and_then(|_| target.read_to_end(&mut current)).map_err(|err| failed(&err))?;
    // Whole as it was, or whole as saved (the save got that far, but not to removing the copy).
    if current == old || current == new {
        return drop_copy();
    }
    let restored = (|| {
        target.set_len(0)?;
        target.rewind()?;
        target.write_all(old)?;
        target.sync_all()
    })();
    restored.map_err(|err| {
        EngineError::Io(format!("{}: putting back the contents an interrupted save kept in {} failed: {err}", file.display(), backup.display()))
    })?;
    drop_copy()
}

/// The names [`write_file_replacing`] tries, in order, for the file it writes beside `file`.
pub(crate) fn temp_names(file: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    let (file, pid) = (file.to_path_buf(), std::process::id());
    (0..8).map(move |n| {
        let mut name = file.clone().into_os_string();
        name.push(format!(".{pid}-{n}.part"));
        PathBuf::from(name)
    })
}

/// Keep the original file and its security metadata. Refuse hard links before truncation: a
/// link inside an automation root can name a file outside it (#1359).
#[cfg(unix)]
fn write_export_checked(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(path)?;
    let opened = file.metadata()?;
    if !opened.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    if opened.nlink() > 1 {
        return Err(hard_link_export_error());
    }
    file.set_len(0)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(any(unix, windows))]
fn hard_link_export_error() -> std::io::Error {
    std::io::Error::other("refusing to overwrite a hard-linked file; choose a new export path")
}

#[cfg(not(any(unix, windows)))]
fn write_export_checked(_path: &Path, _bytes: &[u8]) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Windows' stable std metadata API does not expose the link count. Use a safe kernel wrapper
/// and the same handle for the check and write; no replacement means the destination DACL stays.
#[cfg(windows)]
fn write_export_checked(path: &Path, mut bytes: &[u8]) -> std::io::Result<()> {
    use winsafe::{HFILE, co};
    // Let std retain its Windows filename normalization and create missing destinations without
    // truncation. Canonicalization then supplies a verbatim path, including long and UNC paths,
    // to the raw Win32 wrapper. The handle below is checked before any existing bytes change.
    let _opened = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(path)?;
    let absolute = std::fs::canonicalize(path)?;
    let path = absolute.to_str().filter(|p| !p.contains('\0')).ok_or(std::io::ErrorKind::InvalidInput)?;
    let io_error = |err: winsafe::co::ERROR| std::io::Error::other(err.to_string());
    let (file, _) = HFILE::CreateFile(
        path,
        co::GENERIC::WRITE,
        Some(co::FILE_SHARE::READ | co::FILE_SHARE::WRITE | co::FILE_SHARE::DELETE),
        None,
        co::DISPOSITION::OPEN_EXISTING,
        co::FILE_ATTRIBUTE::NORMAL,
        Some(co::FILE_FLAG::WRITE_THROUGH),
        None,
        None,
    )
    .map_err(io_error)?;
    if file.GetFileType().map_err(io_error)? != co::FILE_TYPE::DISK {
        return Err(std::io::Error::other("not a regular file"));
    }
    match file.GetFileInformationByHandle().map_err(io_error)?.nNumberOfLinks {
        1 => {}
        0 => return Err(std::io::ErrorKind::Unsupported.into()),
        _ => return Err(hard_link_export_error()),
    }
    file.SetEndOfFile().map_err(io_error)?;
    while !bytes.is_empty() {
        // Win32 takes a DWORD length. Small bounded writes also handle short writes correctly.
        let count = file.WriteFile(&bytes[..bytes.len().min(64 * 1024)]).map_err(io_error)? as usize;
        if count == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        bytes = &bytes[count..];
    }
    Ok(())
}

/// Unpack a bundle: the one `.scraft` at its top level and the files beside it, by relative path.
fn read_bundle(bytes: &[u8], limits: BundleLimits) -> Result<(String, std::collections::HashMap<String, Vec<u8>>)> {
    craft_scraft_format::read_bundle(
        bytes,
        craft_scraft_format::BundleLimits { entries: limits.entries, bytes: limits.bytes, session_bytes: session_limit() },
    )
    .map_err(|error| EngineError::Io(error.to_string()))
}

/// The record-enabled audio tracks, each with the input channels it records (those its input
/// route names, "In 3" → 2, wrapped to the device's `input_channels`; with no input,
/// [`NO_INPUT_CHANNEL`](crate::no_input::NO_INPUT_CHANNEL), which records silence) and a new take file
/// `<track>_<NN>.wav` in the `Audio Files` of the session's folder (`unsaved_dir` until it is saved).
/// A name whose first file or any later part is already there is skipped; an error names the track
/// when none of the 1,000 names after the session's sources is free.
pub fn plan_takes(e: &Engine, unsaved_dir: &Path, input_channels: usize) -> Result<Vec<(TrackId, Vec<usize>, PathBuf)>> {
    let dir = e.path.as_deref().and_then(|p| Path::new(p).parent()).unwrap_or(unsaved_dir);
    let s = e.session();
    let take_no = s.sources.len() + 1;
    let existing: Vec<String> = std::fs::read_dir(dir.join("Audio Files"))
        .map(|entries| entries.filter_map(|e| e.ok()?.file_name().into_string().ok()).collect())
        .unwrap_or_default();
    // Names given to tracks earlier in this plan: two names can sanitize alike ("Vox?", "Vox!").
    let mut chosen: Vec<String> = Vec::new();
    let mut plan = Vec::new();
    for t in s.tracks.iter().filter(|t| t.mixer.record_arm && t.kind == TrackKind::Audio && !t.inactive) {
        let first = match &t.mixer.input {
            soundcraft_model::Route::Hardware(h) => crate::no_input::hardware_input_start(h).unwrap_or(0),
            _ => 0,
        };
        let inputs = if t.mixer.input == soundcraft_model::Route::None {
            vec![crate::no_input::NO_INPUT_CHANNEL; t.channels()]
        } else {
            (0..t.channels()).map(|k| first.saturating_add(k) % input_channels.max(1)).collect()
        };
        let file = |n: usize| dir.join("Audio Files").join(format!("{}_{n:02}.wav", sanitize_name(&t.name)));
        // A name is free only when neither its first file nor any later part of a take by that
        // name is there: an unused first file is deleted while a part kept as a clip's source
        // stays, and the recorder can't go on into a part that exists.
        let taken = |p: &Path| p.file_name().and_then(OsStr::to_str).is_some_and(|n| chosen.contains(&fold_case(n)));
        let path = (take_no..take_no + 1_000).map(file).find(|p| !p.exists() && !has_take_parts(&existing, p) && !taken(p)).ok_or_else(|| {
            EngineError::Io(format!("no free take file name for the track \"{}\" in {}", t.name, dir.join("Audio Files").display()))
        })?;
        chosen.extend(path.file_name().and_then(OsStr::to_str).map(fold_case));
        plan.push((t.id, inputs, path));
    }
    Ok(plan)
}

/// A file name as take names are compared: lowercased on every system, as the folder may be on a
/// volume that ignores case whatever the system. Where case matters, that only skips a free name.
fn fold_case(name: &str) -> String {
    name.to_lowercase()
}

/// Whether `names` (a folder's file names) hold a later part ([`take_part`]: `Vox_02-2.wav`,
/// `Vox_02-3.wav`, …) of a take whose first file is `first`.
fn has_take_parts(names: &[String], first: &Path) -> bool {
    let Some(stem) = first.file_stem().and_then(OsStr::to_str) else { return false };
    names.iter().any(|name| {
        fold_case(name)
            .strip_suffix(&fold_case(".wav"))
            .and_then(|n| n.strip_prefix(&format!("{}-", fold_case(stem))))
            .is_some_and(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// Checks that `path` is a file directly inside the media folder `media_dir` once both are
/// canonical (symlinks resolved), so a plan handed to an import cannot name media elsewhere.
pub(crate) fn check_in_media_dir(path: &Path, media_dir: &Path) -> Result<()> {
    let dir = std::fs::canonicalize(media_dir).map_err(|e| EngineError::Io(format!("media folder {}: {e}", media_dir.display())))?;
    let file = std::fs::canonicalize(path).map_err(|e| EngineError::Io(format!("{}: {e}", path.display())))?;
    if file.parent() != Some(dir.as_path()) {
        return Err(EngineError::Io(format!("{} is outside the media folder {}", path.display(), dir.display())));
    }
    Ok(())
}

/// Bounded, root-checked media read for interchange imports.
pub(crate) fn read_interchange_file(path: &Path, limit: u64) -> Result<Vec<u8>> {
    use std::io::Read;
    crate::file_access::check_read(path).map_err(EngineError::Io)?;
    let meta = std::fs::metadata(path).map_err(|e| EngineError::Io(e.to_string()))?;
    if !meta.is_file() || meta.len() > limit {
        return Err(EngineError::Io(format!("{}: not a regular file or exceeds import byte limit", path.display())));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path).and_then(|f| f.take(limit.saturating_add(1)).read_to_end(&mut bytes)).map_err(|e| EngineError::Io(e.to_string()))?;
    if bytes.len() as u64 > limit {
        return Err(EngineError::Io("media exceeds import byte limit".into()));
    }
    Ok(bytes)
}

/// Open only the user-selected regular AAF after checking both automation read roots.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn open_aaf(path: &str, media_dir: &str) -> Result<(std::fs::File, PathBuf)> {
    crate::file_access::check_read(path).map_err(EngineError::Io)?;
    crate::file_access::check_read(media_dir).map_err(EngineError::Io)?;
    let path = std::fs::canonicalize(path).map_err(|e| EngineError::Io(e.to_string()))?;
    crate::file_access::check_read(&path).map_err(EngineError::Io)?;
    if !path.is_file() || !Path::new(media_dir).is_dir() {
        return Err(EngineError::Io("choose an AAF file and its media folder".into()));
    }
    let file = std::fs::File::open(&path).map_err(|e| EngineError::Io(e.to_string()))?;
    Ok((file, path))
}

/// An opened AAF's size in bytes and modification time (nanoseconds from the Unix epoch, signed),
/// as the preview token records them, with a second handle on the same open file (not a new open)
/// to look at them again after the import has read the file's audio.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct AafStamp {
    file: std::fs::File,
    pub(crate) bytes: u64,
    pub(crate) modified_ns: String,
}

#[cfg(not(target_arch = "wasm32"))]
impl AafStamp {
    pub(crate) fn new(file: &std::fs::File) -> Result<Self> {
        let (bytes, modified_ns) = Self::read(file)?;
        Ok(Self { file: file.try_clone().map_err(|e| EngineError::Io(e.to_string()))?, bytes, modified_ns })
    }

    fn read(file: &std::fs::File) -> Result<(u64, String)> {
        let meta = file.metadata().map_err(|e| EngineError::Io(e.to_string()))?;
        let modified = meta.modified().map_err(|e| EngineError::Io(e.to_string()))?.duration_since(std::time::UNIX_EPOCH);
        let modified_ns = match modified {
            Ok(value) => value.as_nanos().to_string(),
            Err(before_epoch) => format!("-{}", before_epoch.duration().as_nanos()),
        };
        Ok((meta.len(), modified_ns))
    }

    /// Refuses when the open file's size or modification time has changed since it was opened,
    /// as after a save in place while its audio was read. The message does not name the file.
    pub(crate) fn check_unchanged(&self) -> Result<()> {
        if Self::read(&self.file)? != (self.bytes, self.modified_ns.clone()) {
            return Err(EngineError::Io("The AAF file changed while its audio was read; analyze it again".into()));
        }
        Ok(())
    }
}

/// Reads an AAF with the pure-Rust interchange reader. Only the user-chosen AAF and media folder
/// are opened; every referenced WAV must be named in that folder (exact name, no search). MXF
/// recordings are only named, not looked for.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_aaf_plan(path: &str, media_dir: &str, composition: Option<&str>) -> Result<Value> {
    use soundcraft_interchange::aaf::{AafOptions, read_aaf, read_turnover};
    let (file, aaf) = open_aaf(path, media_dir)?;
    if file.metadata().map_err(|e| EngineError::Io(e.to_string()))?.len() > 512 * 1024 * 1024 {
        return Err(EngineError::Io("choose an AAF file (at most 512 MiB) and its media folder".into()));
    }
    let media_dir = std::fs::canonicalize(media_dir).map_err(|e| EngineError::Io(e.to_string()))?;
    let base = aaf.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = aaf.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let options = AafOptions { composition, base_dir: &base, default_name: &stem };
    let mut media = LocalMedia { media_dir: Some(media_dir) };
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(file, 512 * 1024 * 1024), &mut bytes).map_err(|e| EngineError::Io(e.to_string()))?;
    let plan = match read_turnover(&bytes, &options, &mut media) {
        Some(Ok(plan)) => Ok(plan),
        turnover => {
            // Its WAVs alone may still be readable, as they are in an AAF without MXF recordings.
            let wavs = read_aaf(std::io::Cursor::new(&bytes), &options, &mut media);
            match turnover {
                Some(Err(why)) => wavs.map_err(|_| why),
                _ => wavs,
            }
        }
    };
    let plan = plan.map_err(|e| EngineError::Io(e.to_string()))?;
    serde_json::to_value(plan).map_err(|e| EngineError::Io(e.to_string()))
}

/// Resolves AAF locators to local WAV files, optionally relinking by exact file name.
#[cfg(not(target_arch = "wasm32"))]
pub struct LocalMedia {
    /// Canonical relink folder. `None` keeps the locator's own path.
    pub media_dir: Option<PathBuf>,
}

#[cfg(not(target_arch = "wasm32"))]
impl soundcraft_interchange::aaf::MediaResolver for LocalMedia {
    fn resolve(&mut self, locator: &Path) -> std::result::Result<soundcraft_interchange::aaf::MediaInfo, soundcraft_interchange::aaf::MediaError> {
        use soundcraft_interchange::aaf::{MediaError, MediaInfo, wav_info};
        let source = lenient_canonical(locator);
        let (path, relinked_from) = match &self.media_dir {
            None => (source, None),
            Some(dir) => {
                let name = source.file_name().ok_or_else(|| MediaError::Invalid(format!("Locator has no file name: {}", source.display())))?;
                let chosen = dir.join(name);
                let resolved = lenient_canonical(&chosen);
                if resolved.parent() != Some(dir.as_path()) {
                    return Err(MediaError::Invalid(format!("Relink escapes media directory: {}", chosen.display())));
                }
                let from = (chosen != source).then(|| source.display().to_string());
                (resolved, from)
            }
        };
        if !path.is_file() {
            return Err(MediaError::Missing(path.display().to_string()));
        }
        crate::file_access::check_read(&path).map_err(MediaError::Invalid)?;
        let file = std::fs::File::open(&path).map_err(|e| MediaError::Invalid(format!("{}: {e}", path.display())))?;
        let info = wav_info(std::io::BufReader::new(file)).map_err(|e| MediaError::Invalid(format!("{}: {e}", path.display())))?;
        Ok(MediaInfo { path: path.display().to_string(), relinked_from, channels: info.channels, frames: info.frames, sample_rate: info.sample_rate })
    }
}

/// `realpath` without requiring the path to exist: the longest existing prefix is canonical
/// (symlinks resolved) and the remaining components are appended after lexical `.`/`..` handling.
#[cfg(not(target_arch = "wasm32"))]
fn lenient_canonical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut lexical = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                lexical.pop();
            }
            other => lexical.push(other),
        }
    }
    let mut tail = Vec::new();
    let mut prefix = lexical.as_path();
    loop {
        if let Ok(real) = std::fs::canonicalize(prefix) {
            return tail.iter().rev().fold(real, |acc: PathBuf, part| acc.join(part));
        }
        match (prefix.parent(), prefix.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                prefix = parent;
            }
            _ => return lexical,
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn read_aaf_plan(_: &str, _: &str, _: Option<&str>) -> Result<Value> {
    Err(EngineError::Io("AAF import needs the desktop app: its media files are read from a local folder".into()))
}

// Every test here plants a link, so the module and its helper are Unix-only. `cfg(test)` stays an
// attribute of its own: clippy allows `unwrap` in tests only under a plain `#[cfg(test)]`.
#[cfg(test)]
#[cfg(unix)]
mod exclusive_tests {
    use super::*;

    /// A fresh empty folder for one test; only the Unix link tests below use it.
    #[cfg_attr(not(unix), allow(dead_code))]
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("soundcraft-io-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    #[test]
    fn a_planted_link_at_the_part_name_is_not_written_through() {
        let dir = scratch("part-link");
        let (target, part) = (dir.join("elsewhere"), dir.join("session.scraft.tmp"));
        std::os::unix::fs::symlink(&target, &part).unwrap();
        write_synced(&part, b"new").unwrap();
        assert!(!target.exists(), "the link's target was created");
        assert_eq!(std::fs::read(&part).unwrap(), b"new", "the link itself was replaced by the file");
        // A leftover regular part file is still replaced.
        write_synced(&part, b"newer").unwrap();
        assert_eq!(std::fs::read(&part).unwrap(), b"newer");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_read_within_a_root_must_resolve_inside_it() {
        let dir = scratch("within");
        let (inside, outside) = (dir.join("group"), dir.join("elsewhere"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(inside.join("a.wav"), b"a").unwrap();
        std::fs::write(outside.join("b.wav"), b"b").unwrap();
        std::os::unix::fs::symlink(outside.join("b.wav"), inside.join("link.wav")).unwrap();
        let root = canonical_path(&inside).unwrap();
        assert_eq!(read_file_inside(&inside.join("a.wav"), &root).unwrap(), b"a");
        assert!(read_file_inside(&inside.join("link.wav"), &root).is_err());
        // a FIFO with no writer is refused, not waited on (Linux: the coreutils tool makes it)
        #[cfg(target_os = "linux")]
        if std::process::Command::new("mkfifo").arg(inside.join("pipe.wav")).status().is_ok_and(|s| s.success()) {
            let err = read_file_inside(&inside.join("pipe.wav"), &root).unwrap_err().to_string();
            assert!(err.contains("not a regular file"), "{err}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn export_skips_a_name_held_by_a_dangling_link() {
        let dir = scratch("export-link");
        let e = crate::demo::demo_engine();
        let (t, c) = e.session().tracks.iter().find_map(|t| t.clips().iter().find(|c| c.is_audio()).map(|c| (t.id, c.clone()))).unwrap();
        let _ = t;
        let target = dir.join("elsewhere.wav");
        std::os::unix::fs::symlink(&target, dir.join(format!("{}.wav", sanitize_name(&c.name)))).unwrap();
        assert_eq!(export_clips(&e, &[c.id], &dir.to_string_lossy()).unwrap(), 1);
        assert!(!target.exists(), "the export followed the link");
        assert!(dir.join(format!("{}-2.wav", sanitize_name(&c.name))).is_file(), "the next free name was used");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With a write root, a link out of it that holds the name is still just an occupied name.
    #[cfg(unix)]
    #[test]
    fn export_skips_a_link_out_of_the_write_root_too() {
        let dir = scratch("export-root-link");
        let e = crate::demo::demo_engine();
        let c = e.session().tracks.iter().find_map(|t| t.clips().iter().find(|c| c.is_audio()).cloned()).unwrap();
        let elsewhere = scratch("export-root-elsewhere");
        let target = elsewhere.join("target.wav");
        std::os::unix::fs::symlink(&target, dir.join(format!("{}.wav", sanitize_name(&c.name)))).unwrap();
        let roots = crate::file_access::AutomationRoots::new(&[], &[&dir]).unwrap().unwrap();
        let n = crate::file_access::confine(Some(&roots), || export_clips(&e, &[c.id], &dir.to_string_lossy())).unwrap();
        assert_eq!(n, 1);
        assert!(!target.exists(), "the export followed the link out of the root");
        assert!(dir.join(format!("{}-2.wav", sanitize_name(&c.name))).is_file(), "the next free name was used");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&elsewhere);
    }
}

#[cfg(test)]
mod stem_tests {
    #[test]
    fn stems_one_file_per_track() {
        let mut e = crate::demo::demo_engine();
        let dir = std::env::temp_dir().join(format!("soundcraft-stems-{}", std::process::id()));
        let r = e
            .execute("file.bounce_stems", &serde_json::json!({"dir": dir.to_string_lossy(), "start": {"seconds": 10.0}, "end": {"seconds": 11.0}}))
            .unwrap();
        let n = r["files"].as_array().map_or(0, Vec::len);
        assert_eq!(n, 7, "{r}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The largest gap between the 16-bit stem in `dir16` and the 32-bit float one in `dir32`, in LSBs.
    fn max_error_lsb(dir16: &std::path::Path, dir32: &std::path::Path) -> f64 {
        let mut worst = 0.0f64;
        let mut names: Vec<_> = std::fs::read_dir(dir32).unwrap().map(|f| f.unwrap().file_name()).collect();
        names.sort();
        assert!(!names.is_empty());
        for name in names {
            let (_, float) = craft_audio::decode(&std::fs::read(dir32.join(&name)).unwrap(), None).unwrap();
            let (_, int) = craft_audio::decode(&std::fs::read(dir16.join(&name)).unwrap(), None).unwrap();
            for (f, i) in float.channels.iter().zip(&int.channels) {
                for (a, b) in f.iter().zip(i) {
                    worst = worst.max((f64::from(a.clamp(-1.0, 1.0)) - f64::from(*b)).abs() * 32768.0);
                }
            }
        }
        worst
    }

    #[test]
    fn stems_dither_only_when_asked() {
        let mut e = crate::demo::demo_engine();
        let root = std::env::temp_dir().join(format!("soundcraft-stems-dither-{}", std::process::id()));
        let mut bounce = |name: &str, extra: serde_json::Value| {
            let dir = root.join(name);
            let mut p = serde_json::json!({"dir": dir.to_string_lossy(), "start": {"seconds": 10.0}, "end": {"seconds": 10.5}});
            for (k, v) in extra.as_object().unwrap() {
                p[k] = v.clone();
            }
            e.execute("file.bounce_stems", &p).unwrap();
            dir
        };
        let float = bounce("float", serde_json::json!({"bit_depth": "32f"}));
        let plain = bounce("plain", serde_json::json!({"bit_depth": "16", "dither": false}));
        let dithered = bounce("dithered", serde_json::json!({"bit_depth": "16"}));
        // Without dither every sample is the float one rounded to the nearest step; TPDF dither of
        // ±1 LSB moves some of them further than half a step.
        let plain_error = max_error_lsb(&plain, &float);
        let dithered_error = max_error_lsb(&dithered, &float);
        assert!(plain_error <= 0.5 + 1e-3, "{plain_error}");
        assert!(dithered_error > 0.6, "{dithered_error}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
#[cfg(test)]
mod export_replacement_tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::{PermissionsExt, symlink};
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("soundcraft-export-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    /// An AAF saved in place after the import opened it (more bytes, or the same bytes with a new
    /// modification time) is seen through the import's own handle and refused without its path.
    #[test]
    fn an_aaf_saved_in_place_after_it_was_opened_is_refused() {
        use std::io::Write as _;
        let dir = scratch("aaf-saved-in-place");
        let path = dir.join("generated.aaf");
        let mut pcm = craft_audio::pcm_wav_header(4, 1, 48_000, 16);
        pcm.extend_from_slice(&[0, 0, 1, 0]);
        std::fs::write(&path, &pcm).unwrap();
        let stamp = AafStamp::new(&std::fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(stamp.bytes, pcm.len() as u64);
        stamp.check_unchanged().unwrap();

        let mut editor = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        editor.write_all(&[2, 0]).unwrap();
        let refused = stamp.check_unchanged().unwrap_err().to_string();
        assert!(!refused.contains("generated") && !refused.contains("aaf-saved-in-place"), "{refused}");

        let resized = AafStamp::new(&std::fs::File::open(&path).unwrap()).unwrap();
        resized.check_unchanged().unwrap();
        editor.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000)).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), resized.bytes, "only the modification time changed");
        assert!(resized.check_unchanged().is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn export_refuses_hard_links_before_truncating_and_refuses_nonfiles() {
        let dir = scratch("hard-links");
        let original = dir.join("original.mid");
        let write_root = dir.join("write");
        std::fs::create_dir(&write_root).unwrap();
        let destination = write_root.join("export.mid");
        std::fs::write(&original, b"old").unwrap();
        std::fs::hard_link(&original, &destination).unwrap();
        for confined in [false, true] {
            let roots = if confined { crate::file_access::AutomationRoots::new(&[], &[&write_root]).unwrap() } else { None };
            let result = crate::file_access::confine(roots.as_ref(), || write_file(destination.to_str().unwrap(), b"new"));
            assert!(result.unwrap_err().to_string().contains("hard-linked"));
        }
        assert_eq!(std::fs::read(&original).unwrap(), b"old");
        assert_eq!(std::fs::read(&destination).unwrap(), b"old");
        let folder = dir.join("folder");
        std::fs::create_dir(&folder).unwrap();
        assert!(write_file(folder.to_str().unwrap(), b"new").is_err());
        assert!(folder.is_dir());
        assert!(!std::fs::read_dir(&dir).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with(".soundcraft-")));
        let _ = std::fs::remove_dir_all(dir);
    }
    #[cfg(windows)]
    #[test]
    fn export_supports_paths_longer_than_max_path() {
        let root = scratch("long-path");
        let mut dir = root.clone();
        while dir.as_os_str().len() < 280 {
            dir.push("long-folder-component");
        }
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("export.mid");
        write_file(path.to_str().unwrap(), b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        write_file(path.to_str().unwrap(), b"replacement").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"replacement");
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn export_writes_all_chunks_and_truncates_an_existing_file() {
        let dir = scratch("chunks");
        let path = dir.join("export.mid");
        let bytes = vec![0x5a; 128 * 1024 + 17];
        write_file(path.to_str().unwrap(), &bytes).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        write_file(path.to_str().unwrap(), b"").unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn export_refuses_readonly_files_without_changing_their_bytes() {
        let dir = scratch("readonly");
        let path = dir.join("readonly.mid");
        std::fs::write(&path, b"old contents").unwrap();
        let original = std::fs::metadata(&path).unwrap().permissions();
        let mut readonly = original.clone();
        readonly.set_readonly(true);
        std::fs::set_permissions(&path, readonly).unwrap();
        let result = write_file(path.to_str().unwrap(), b"new");
        let bytes = std::fs::read(&path).unwrap();
        std::fs::set_permissions(&path, original).unwrap();
        assert!(result.is_err());
        assert_eq!(bytes, b"old contents");
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[cfg(any(unix, windows))]
    #[test]
    fn export_preserves_the_existing_file_identity_and_security_metadata() {
        let dir = scratch("identity");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"long old contents").unwrap();
        #[cfg(unix)]
        let identity = |p: &Path| {
            use std::os::unix::fs::MetadataExt as _;
            let m = std::fs::metadata(p).unwrap();
            (m.dev(), m.ino(), m.uid(), m.gid())
        };
        #[cfg(windows)]
        let identity = |p: &Path| {
            use winsafe::{HFILE, co};
            let (file, _) = HFILE::CreateFile(
                p.to_str().unwrap(),
                co::GENERIC::READ,
                None,
                None,
                co::DISPOSITION::OPEN_EXISTING,
                co::FILE_ATTRIBUTE::NORMAL,
                None,
                None,
                None,
            )
            .unwrap();
            let i = file.GetFileInformationByHandle().unwrap();
            (i.dwVolumeSerialNumber, i.nFileIndex())
        };
        let before = identity(&path);
        write_file(path.to_str().unwrap(), b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        // No inode/file-record replacement: owner, group and access-control lists stay attached
        // to the same file rather than being inherited anew from the parent directory.
        assert_eq!(identity(&path), before);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn export_replacement_preserves_existing_permissions_and_new_files_are_private() {
        let dir = scratch("permissions");
        for mode in [0o600, 0o640] {
            let path = dir.join(format!("{mode:o}.mid"));
            std::fs::write(&path, b"old").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            write_file(path.to_str().unwrap(), b"new").unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"new");
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, mode);
        }
        let path = dir.join("new.mid");
        write_file(path.to_str().unwrap(), b"new").unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        let _ = std::fs::remove_dir_all(dir);
    }
    #[cfg(unix)]
    #[test]
    fn export_replacement_preserves_a_symlink_and_refuses_a_dangling_one() {
        let dir = scratch("symlinks");
        let target = dir.join("target.mid");
        let link = dir.join("link.mid");
        std::fs::write(&target, b"old").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        symlink("target.mid", &link).unwrap();
        for confined in [false, true] {
            let roots = if confined { crate::file_access::AutomationRoots::new(&[], &[&dir]).unwrap() } else { None };
            crate::file_access::confine(roots.as_ref(), || write_file(link.to_str().unwrap(), b"new")).unwrap();
            assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
            assert_eq!(std::fs::read(&target).unwrap(), b"new");
            assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let missing = dir.join("missing.mid");
        let dangling = dir.join("dangling.mid");
        symlink(&missing, &dangling).unwrap();
        assert!(write_file(dangling.to_str().unwrap(), b"new").is_err());
        assert!(std::fs::symlink_metadata(&dangling).unwrap().file_type().is_symlink());
        assert!(!missing.exists());
        assert!(!std::fs::read_dir(&dir).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with(".soundcraft-")));
        let _ = std::fs::remove_dir_all(dir);
    }
    /// A preset saved again at a path longer than `MAX_PATH` is replaced, not refused: std writes
    /// such paths, so the swap must take them too.
    #[cfg(windows)]
    #[test]
    fn replacing_keeps_working_past_max_path() {
        let mut dir = scratch("long");
        let root = dir.clone();
        while dir.as_os_str().len() < 280 {
            dir.push("a-folder-name-of-forty-characters-or-so");
        }
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("vox.json");
        let path = file.to_str().unwrap();
        write_file_replacing(path, b"old").unwrap();
        write_file_replacing(path, b"new").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Replacing a preset keeps its access list. The test preset is made private (inheritance
    /// removed, its owner and the system only), read back with `icacls`, saved again, and read
    /// back again.
    #[cfg(windows)]
    #[test]
    fn replacing_keeps_the_access_list() {
        let dir = scratch("dacl");
        let file = dir.join("vox.json");
        let path = file.to_str().unwrap();
        write_file_replacing(path, b"old").unwrap();
        let access_list = || {
            let out = std::process::Command::new("icacls").arg(&file).output().unwrap();
            assert!(out.status.success(), "icacls could not read the access list");
            String::from_utf8_lossy(&out.stdout).replace(path, "")
        };
        let inherited = access_list();
        let private =
            std::process::Command::new("icacls").arg(&file).args(["/inheritance:r", "/grant:r", "*S-1-3-4:F", "*S-1-5-18:F"]).output().unwrap();
        assert!(private.status.success(), "icacls could not set the access list");
        let set = access_list();
        assert_ne!(set, inherited, "the test preset's access list changed");
        write_file_replacing(path, b"new").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        let kept = access_list();
        println!("access list before the save:{set}access list after the save:{kept}comparing the two");
        assert_eq!(kept, set, "the replaced preset kept its access list");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// On Linux a preset's access control list survives a save. The test adds an entry for the
    /// preset's own owner, which grants nothing new. Where `setfacl` or ACL support is missing it
    /// is skipped with the reason printed, except under CI (`CI` set), where that fails it.
    #[cfg(target_os = "linux")]
    #[test]
    fn replacing_keeps_an_access_control_list() {
        use std::os::unix::fs::MetadataExt as _;
        let dir = scratch("acl");
        let file = dir.join("vox.json");
        let path = file.to_str().unwrap();
        write_file_replacing(path, b"old").unwrap();
        let access_list = |file: &Path| {
            let mut buf = vec![0u8; 64 * 1024];
            rustix::fs::getxattr(file, "system.posix_acl_access", &mut buf[..]).map(|n| buf[..n].to_vec())
        };
        let entry = format!("u:{}:r", std::fs::metadata(&file).unwrap().uid());
        match std::process::Command::new("setfacl").args(["-m", &entry]).arg(&file).output() {
            Ok(out) if out.status.success() => {}
            other => {
                assert!(std::env::var_os("CI").is_none(), "setfacl is missing or this filesystem has no ACLs ({other:?})");
                eprintln!("skipped: setfacl is missing or this filesystem has no ACLs ({other:?})");
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
        }
        let set = access_list(&file).unwrap();
        write_file_replacing(path, b"new").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        let kept = access_list(&file).unwrap();
        println!("comparing the access list before ({} bytes) and after ({} bytes) the save", set.len(), kept.len());
        assert_eq!(kept, set, "the replaced preset kept its access list");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Saving in place, as macOS and FreeBSD replace a preset, keeps the same file. A write that
    /// fails halfway puts the old contents back and leaves nothing beside the preset. It runs on
    /// every Unix so Linux CI covers it.
    #[cfg(unix)]
    #[test]
    fn writing_in_place_survives_a_failed_write() {
        use std::io::Write as _;
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let dir = scratch("in-place");
        let file = dir.join("vox.json");
        std::fs::write(&file, b"the old preset").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
        let inode = std::fs::metadata(&file).unwrap().ino();
        let half_then_fail = |f: &mut std::fs::File, bytes: &[u8]| {
            f.write_all(&bytes[..bytes.len() / 2])?;
            Err(std::io::Error::other("the disk filled up"))
        };
        assert!(write_in_place(&file, b"a new preset that never lands", half_then_fail).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"the old preset", "the old contents were put back");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "the backup was removed");
        write_in_place(&file, b"new", |f, bytes| f.write_all(bytes)).unwrap();
        let after = std::fs::metadata(&file).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        assert_eq!((after.ino(), after.mode() & 0o777), (inode, 0o640), "it is still the same file, with its permissions");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "the backup was removed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A user's file named like the copy an interrupted save keeps is not that copy: saving a preset,
    /// new or replaced, leaves it alone.
    #[test]
    fn saving_keeps_a_users_file_named_like_the_saving_copy() {
        let dir = scratch("users-copy-name");
        let file = dir.join("vox.json");
        let theirs = dir.join("vox.json.old-while-saving");
        std::fs::write(&theirs, b"my own notes").unwrap();
        write_file_replacing(file.to_str().unwrap(), b"first").unwrap();
        write_file_replacing(file.to_str().unwrap(), b"second").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"second");
        assert_eq!(std::fs::read(&theirs).unwrap(), b"my own notes", "the user's file was kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two saves of one file never mix: one still writing it turns the other away, and a longer
    /// write that slips in anyway leaves none of its bytes past the end of this one. A file the
    /// read root doesn't hold is never copied.
    #[cfg(unix)]
    #[test]
    fn writing_in_place_never_mixes_two_saves() {
        use std::io::Write as _;
        let dir = scratch("in-place-race");
        let file = dir.join("vox.json");
        std::fs::write(&file, b"the old preset").unwrap();
        let held = std::fs::File::open(&file).unwrap();
        held.lock().unwrap();
        assert!(write_in_place(&file, b"new", |f, bytes| f.write_all(bytes)).is_err(), "a save in progress turns this one away");
        drop(held);
        assert_eq!(std::fs::read(&file).unwrap(), b"the old preset");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing was left beside the preset");

        let racing = |f: &mut std::fs::File, bytes: &[u8]| {
            std::fs::OpenOptions::new().write(true).open(&file)?.write_all(b"a much longer preset another save wrote")?;
            f.write_all(bytes)
        };
        write_in_place(&file, b"short", racing).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"short", "no bytes of the longer write are left");

        let elsewhere = dir.join("read-root");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let roots = crate::file_access::AutomationRoots::new(&[&elsewhere], &[&dir]).unwrap();
        let copied = crate::file_access::confine(roots.as_ref(), || write_in_place(&file, b"new", |f, bytes| f.write_all(bytes)));
        assert!(copied.is_err(), "a file outside the read root is not read to keep a copy");
        assert_eq!(std::fs::read(&file).unwrap(), b"short");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A swap Windows refuses leaves the old file in place and nothing beside it.
    #[cfg(windows)]
    #[test]
    fn a_refused_swap_keeps_the_old_file() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let dir = scratch("refused");
        let file = dir.join("vox.json");
        let path = file.to_str().unwrap();
        write_file_replacing(path, b"old").unwrap();
        // Held open without delete sharing, the old file can't be moved aside.
        let held = std::fs::OpenOptions::new().read(true).share_mode(1 | 2).open(&file).unwrap();
        assert!(write_file_replacing(path, b"new").is_err());
        drop(held);
        assert_eq!(std::fs::read(&file).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing was left beside the preset");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Whatever state a failed swap stops in, a preset ends up under the file's name: the old one
    /// moved back from aside, or else the new one when it is the only copy left.
    #[cfg(windows)]
    #[test]
    fn a_failed_swap_never_loses_the_preset() {
        let dir = scratch("settle");
        let (file, tmp, backup) = (dir.join("vox.json"), dir.join("vox.json.part"), dir.join("vox.json.bak"));
        // Old file moved aside, new one not moved in.
        std::fs::write(&backup, b"old").unwrap();
        std::fs::write(&tmp, b"new").unwrap();
        settle_failed_swap(&file, &tmp, &backup);
        assert_eq!(std::fs::read(&file).unwrap(), b"old");
        assert!(!tmp.exists() && !backup.exists());
        // Old file gone, new one not moved in.
        std::fs::remove_file(&file).unwrap();
        std::fs::write(&tmp, b"new").unwrap();
        settle_failed_swap(&file, &tmp, &backup);
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        assert!(!tmp.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod clip_tests {
    /// The browser has no disk to find earlier files on: same-named clips get their own names
    /// from the export itself, as they do from the folder natively (#1409).
    #[test]
    fn same_named_clips_get_their_own_names_with_nothing_on_disk() {
        let dir = std::env::temp_dir().join(format!("sc-clip-names-{}", std::process::id()));
        let mut names = super::ClipNames::default();
        for want in ["Take.wav", "Take-2.wav", "Take-3.wav"] {
            let path = super::clip_file(&dir.to_string_lossy(), "Take", &mut names, std::path::Path::exists).unwrap();
            assert_eq!(path, dir.join(want));
        }
        assert!(!dir.exists());
    }

    /// A file already in the folder is still skipped, and a run of same-named clips picks up where
    /// the last one left off instead of looking at every earlier name again for each clip.
    #[test]
    fn same_named_clips_skip_files_on_disk_and_do_not_count_up_from_the_start_each_time() {
        let dir = std::env::temp_dir().join(format!("sc-clip-disk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Take-2.wav"), b"").unwrap();
        let looked = std::cell::Cell::new(0usize);
        let on_disk = |p: &std::path::Path| {
            looked.set(looked.get() + 1);
            p.exists()
        };
        let mut names = super::ClipNames::default();
        for want in ["Take.wav", "Take-3.wav", "Take-4.wav"] {
            let path = super::clip_file(&dir.to_string_lossy(), "Take", &mut names, on_disk).unwrap();
            assert_eq!(path, dir.join(want));
        }
        let before = looked.get();
        for _ in 0..1_000 {
            super::clip_file(&dir.to_string_lossy(), "Take", &mut names, on_disk).unwrap();
        }
        assert_eq!(looked.get() - before, 1_000);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
