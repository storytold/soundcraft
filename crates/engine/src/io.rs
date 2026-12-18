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
pub use record::{Recording, Take, add_recording, live_span, place_recording, take_file_samples, take_part};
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

/// Write one output file: to `path` natively; in the browser, delivered under its file name.
/// Without this, every export on the web failed with «operation not supported on this platform».
/// Replacing an existing file leaves either the old contents or the new ones where the file can be
/// replaced whole. Where it can only be written in place (its folder takes no
/// new file, its owner can't be given, another Unix), a write that fails part-way leaves part of
/// the new contents, as before #2144.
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
    // An existing file is replaced whole, so a write that fails leaves the old one (#2144). A new
    // file, and one that can only be written where it is, is written in place: that one is
    // truncated first, so there a write that fails leaves part of the new contents.
    match replace::replace_existing(&path, bytes).map_err(err)? {
        replace::Outcome::Replaced => Ok(()),
        replace::Outcome::InPlace => write_export_checked(&path, bytes).map_err(err),
    }
}

/// Write in place: creates the file, or keeps the original file and its security metadata.
/// Refuse hard links before truncation: a link inside an automation root can name a file outside
/// it (#1359).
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

/// Replacing an exported file whole (#2144): the new bytes go to a temporary file beside the
/// target, which is synced and then put in the target's place, so the target holds the old
/// contents or the new ones and never part of either. A write that fails (a full disk, a drive
/// that went away) leaves the old file as it was.
///
/// The new file takes over what the old one carried besides its bytes: owner, group, mode and
/// extended attributes on Linux; those and the access-control list on macOS (the old file is
/// copied onto the temporary one, which is then emptied); the access-control list, attributes and named streams on
/// Windows (`ReplaceFile`). Where that can't be done (the folder takes no new file, the owner
/// can't be given, there is no room for the copy on macOS, another Unix) the caller writes the
/// file in place, as before this module, and the guarantee above does not hold.
///
/// What is not covered: a file put at the target's path by another program between the last
/// check and the swap is replaced unseen (no call here renames on condition of what it
/// replaces); and on Windows the temporary file has the access-control list its folder hands
/// down until the swap gives it the old file's, so it is opened shared with nobody while it is
/// written, and for the moment between closing it and the swap it can be read by whoever the
/// folder lets in.
mod replace {

    use std::fs::File;
    use std::path::{Path, PathBuf};

    /// How [`replace_existing`] left things.
    pub(super) enum Outcome {
        /// The target now holds the new bytes.
        Replaced,
        /// Nothing was changed: the target does not exist yet, or it can only be written in place.
        InPlace,
    }

    /// Replace the regular file at `path` (links already followed) with `bytes`. Refuses a
    /// hard-linked or non-regular target before anything changes.
    pub(super) fn replace_existing(path: &Path, bytes: &[u8]) -> std::io::Result<Outcome> {
        replace_existing_with(path, |file| std::io::Write::write_all(file, bytes))
    }

    /// [`replace_existing_with`] through a temporary file the test names itself.
    #[cfg(test)]
    pub(super) fn replace_existing_through(
        path: &Path,
        temp: &Path,
        write: impl FnOnce(&mut File) -> std::io::Result<()>,
    ) -> std::io::Result<Outcome> {
        let Some(old) = platform::existing(path)? else { return Ok(Outcome::InPlace) };
        replace_through(&old, temp, write)
    }

    /// [`replace_existing`] with the writing left to `write`, so a test can make it fail part-way.
    pub(super) fn replace_existing_with(path: &Path, write: impl FnOnce(&mut File) -> std::io::Result<()>) -> std::io::Result<Outcome> {
        let Some(old) = platform::existing(path)? else { return Ok(Outcome::InPlace) };
        let Some(temp) = temp_beside(&old.path) else { return Ok(Outcome::InPlace) };
        replace_through(&old, &temp, write)
    }

    /// [`replace_existing_with`] once the old file is known, through the temporary file `temp`.
    fn replace_through(old: &platform::Existing, temp: &Path, write: impl FnOnce(&mut File) -> std::io::Result<()>) -> std::io::Result<Outcome> {
        if crate::file_access::check_write(temp).is_err() {
            return Ok(Outcome::InPlace);
        }
        let mut file = match platform::stage(old, temp) {
            Ok(Some(file)) => file,
            // Something has the temporary name already (only making the file answers so): it is
            // not this export's to remove.
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => return Err(err),
            // No new file can be made here, or it can't be made to match: write in place instead.
            Ok(None) => return in_place(temp),
            Err(err) if matches!(err.kind(), std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem) => {
                return in_place(temp);
            }
            Err(err) => return Err(failed(err, temp)),
        };
        let written = write(&mut file).and_then(|()| file.sync_all());
        drop(file);
        if let Err(err) = written {
            return Err(failed(err, temp));
        }
        match platform::swap(old, temp) {
            Ok(Outcome::Replaced) => {
                super::sync_dir(old.path.parent().unwrap_or(Path::new("")));
                Ok(Outcome::Replaced)
            }
            Ok(Outcome::InPlace) => in_place(temp),
            Err(SwapError { error, keep: true }) => Err(error),
            Err(SwapError { error, keep: false }) => Err(failed(error, temp)),
        }
    }

    /// Why a swap did not happen, and whether the temporary file is to stay (it is then the only
    /// copy of the export, and the error names it).
    pub(super) struct SwapError {
        error: std::io::Error,
        keep: bool,
    }

    impl From<std::io::Error> for SwapError {
        fn from(error: std::io::Error) -> Self {
            Self { error, keep: false }
        }
    }

    fn discard(temp: &Path) -> std::io::Result<()> {
        match std::fs::remove_file(temp) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        }
    }

    /// Nothing was changed and the caller writes in place, unless the temporary file can't be
    /// taken away: then that is the error, since something was left behind.
    fn in_place(temp: &Path) -> std::io::Result<Outcome> {
        let left =
            |err: std::io::Error| std::io::Error::new(err.kind(), format!("the temporary file {} could not be removed: {err}", temp.display()));
        discard(temp).map(|()| Outcome::InPlace).map_err(left)
    }

    /// `error`, which ended the replacement, with the temporary file taken away; when it can't be,
    /// the error says that it remains.
    fn failed(error: std::io::Error, temp: &Path) -> std::io::Error {
        match discard(temp) {
            Ok(()) => error,
            Err(left) => std::io::Error::new(error.kind(), format!("{error}; the temporary file {} could not be removed: {left}", temp.display())),
        }
    }

    /// A name in `path`'s folder that nothing else uses or can guess: `.soundcraft-export-<random>.part`.
    fn temp_beside(path: &Path) -> Option<PathBuf> {
        use std::hash::{BuildHasher as _, Hasher as _};
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u32(std::process::id());
        hasher.write_u64(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        Some(path.parent()?.join(format!(".soundcraft-export-{:016x}.part", hasher.finish())))
    }

    #[cfg(unix)]
    mod platform {
        use super::{Outcome, SwapError};
        use std::fs::File;
        use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
        use std::path::{Path, PathBuf};

        /// The file about to be replaced, as it was found.
        pub(super) struct Existing {
            pub(super) path: PathBuf,
            metadata: std::fs::Metadata,
        }

        pub(super) fn existing(path: &Path) -> std::io::Result<Option<Existing>> {
            let metadata = match std::fs::symlink_metadata(path) {
                Ok(m) => m,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(err) => return Err(err),
            };
            if !metadata.is_file() {
                return Err(std::io::Error::other("not a regular file"));
            }
            // The file itself must be open to writing by this user, as it had to be when exports
            // were written in place: a folder that takes new files is not leave to replace a file
            // in it that the user may not write.
            let opened = std::fs::OpenOptions::new().write(true).open(path)?.metadata()?;
            if (opened.dev(), opened.ino()) != (metadata.dev(), metadata.ino()) || !opened.is_file() {
                return Err(std::io::Error::other("not a regular file"));
            }
            if opened.nlink() > 1 {
                return Err(super::super::hard_link_export_error());
            }
            Ok(Some(Existing { path: path.to_path_buf(), metadata: opened }))
        }

        /// A new, empty file at `temp` that carries what `old` carries besides its bytes, open for
        /// writing. `None` when that can't be done here.
        pub(super) fn stage(old: &Existing, temp: &Path) -> std::io::Result<Option<File>> {
            let Some(file) = start(old, temp)? else { return Ok(None) };
            let made = file.metadata()?;
            let (uid, gid) = (old.metadata.uid(), old.metadata.gid());
            if (made.uid(), made.gid()) != (uid, gid) && std::os::unix::fs::fchown(&file, Some(uid), Some(gid)).is_err() {
                return Ok(None);
            }
            // After the owner: giving a file away clears its set-id bits.
            file.set_permissions(old.metadata.permissions())?;
            Ok(Some(file))
        }

        /// macOS: the temporary file is made first, private and empty, and the old file is then
        /// copied onto it. Copying onto a file that exists makes the system copy everything the
        /// old file carries (`fcopyfile` with `COPYFILE_ALL`): mode, extended attributes and
        /// access-control list. A copy to a new name would be a clone, which leaves the
        /// access-control list behind. Then it is emptied. The copy needs room for the old file's
        /// bytes: where there is none, the caller writes in place, which needs none.
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        fn start(old: &Existing, temp: &Path) -> std::io::Result<Option<File>> {
            drop(std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(temp)?);
            match std::fs::copy(&old.path, temp) {
                Ok(_) => {}
                Err(err) if matches!(err.kind(), std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded) => return Ok(None),
                Err(err) => return Err(err),
            }
            // Not followed if something replaced the copy with a link in the meantime.
            let file = std::fs::OpenOptions::new().write(true).custom_flags(O_NOFOLLOW).open(temp)?;
            file.set_len(0)?;
            Ok(Some(file))
        }

        /// `O_NOFOLLOW` on Apple platforms (`<sys/fcntl.h>`).
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        const O_NOFOLLOW: i32 = 0x0100;

        /// Linux: a new private file, then the old file's extended attributes (which hold its POSIX
        /// access-control list and security label).
        #[cfg(any(target_os = "linux", target_os = "android"))]
        fn start(old: &Existing, temp: &Path) -> std::io::Result<Option<File>> {
            let file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(temp)?;
            Ok(carry_attributes(&old.path, &file).then_some(file))
        }

        /// Give `file` every extended attribute of `from` that it does not already have with the same
        /// value, and take from it those `from` does not have: an access-control list handed down by
        /// the folder's default one would let in someone the old file did not. False when one can't
        /// be read, set or removed. A file system without them has none to carry.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        fn carry_attributes(from: &Path, file: &File) -> bool {
            use rustix::fs::{XattrFlags, fgetxattr, flistxattr, fremovexattr, fsetxattr, getxattr, listxattr};
            use rustix::io::Errno;
            // Read into a buffer that grows until the answer fits. Linux holds a value to 64 KiB.
            fn read(mut call: impl FnMut(&mut [u8]) -> rustix::io::Result<usize>) -> rustix::io::Result<Vec<u8>> {
                let mut buf = vec![0u8; 4096];
                loop {
                    match call(&mut buf) {
                        Ok(size) => {
                            buf.truncate(size);
                            return Ok(buf);
                        }
                        Err(Errno::RANGE) if buf.len() < (1 << 20) => buf.resize(buf.len() * 4, 0),
                        Err(err) => return Err(err),
                    }
                }
            }
            let names = match read(|buf| listxattr(from, buf)) {
                Ok(names) => names,
                Err(Errno::NOTSUP) => return true,
                Err(_) => return false,
            };
            let named = |list: &[u8], name: &[u8]| list.split(|b| *b == 0).any(|n| n == name);
            let carried = names.split(|b| *b == 0).filter(|name| !name.is_empty()).all(|name| {
                let Ok(value) = read(|buf| getxattr(from, name, buf)) else { return false };
                read(|buf| fgetxattr(file, name, buf)).is_ok_and(|have| have == value) || fsetxattr(file, name, &value, XattrFlags::empty()).is_ok()
            });
            let Ok(mine) = read(|buf| flistxattr(file, buf)) else { return false };
            // A security label is the system's to give: one the old file lacks is left alone.
            carried
                && mine
                    .split(|b| *b == 0)
                    .filter(|name| !name.is_empty() && !named(&names, name) && !name.starts_with(b"security."))
                    .all(|name| fremovexattr(file, name).is_ok())
        }

        /// Other Unix systems keep access-control lists where this crate can't read them yet.
        #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux", target_os = "android")))]
        fn start(_old: &Existing, _temp: &Path) -> std::io::Result<Option<File>> {
            Ok(None)
        }

        /// Put `temp` in the old file's place, unless that file is seen to have changed while the new
        /// one was written. The check and the rename are two calls: a file put there between them
        /// is replaced unseen.
        pub(super) fn swap(old: &Existing, temp: &Path) -> Result<Outcome, SwapError> {
            let now = std::fs::symlink_metadata(&old.path)?;
            let changed = || std::io::Error::other("the file changed while it was being exported; nothing was replaced");
            if (now.dev(), now.ino(), now.nlink()) != (old.metadata.dev(), old.metadata.ino(), 1) {
                return Err(changed().into());
            }
            // The new file has the owner and mode the old one had when the export began: put in
            // its place now, it would undo a change made to them since (access taken away, say).
            if (now.mode(), now.uid(), now.gid()) != (old.metadata.mode(), old.metadata.uid(), old.metadata.gid()) {
                return Err(changed().into());
            }
            std::fs::rename(temp, &old.path)?;
            Ok(Outcome::Replaced)
        }
    }

    #[cfg(windows)]
    mod platform {
        use super::{Outcome, SwapError};
        use std::fs::File;
        use std::path::{Path, PathBuf};
        use winsafe::{HFILE, co};

        /// The file about to be replaced: its path with links followed, in the form Win32 takes at any
        /// length, and which file that was (volume and index).
        pub(super) struct Existing {
            pub(super) path: PathBuf,
            identity: (u32, u64),
        }

        /// Which file is at `name`, a regular one with no second link.
        fn identity(name: &str) -> std::io::Result<(u32, u64)> {
            let io_error = |err: co::ERROR| std::io::Error::other(err.to_string());
            // Asks for no access to the bytes, so a file another program has open still answers.
            let (file, _) = HFILE::CreateFile(
                name,
                co::GENERIC::default(),
                Some(co::FILE_SHARE::READ | co::FILE_SHARE::WRITE | co::FILE_SHARE::DELETE),
                None,
                co::DISPOSITION::OPEN_EXISTING,
                co::FILE_ATTRIBUTE::NORMAL,
                None,
                None,
                None,
            )
            .map_err(io_error)?;
            if file.GetFileType().map_err(io_error)? != co::FILE_TYPE::DISK {
                return Err(std::io::Error::other("not a regular file"));
            }
            let info = file.GetFileInformationByHandle().map_err(io_error)?;
            match info.nNumberOfLinks {
                1 => Ok((info.dwVolumeSerialNumber, info.nFileIndex())),
                0 => Err(std::io::ErrorKind::Unsupported.into()),
                _ => Err(super::super::hard_link_export_error()),
            }
        }

        pub(super) fn existing(path: &Path) -> std::io::Result<Option<Existing>> {
            match std::fs::metadata(path) {
                Ok(m) if m.is_file() => {}
                Ok(_) => return Err(std::io::Error::other("not a regular file")),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(err) => return Err(err),
            }
            let path = std::fs::canonicalize(path)?;
            let name = path.to_str().filter(|p| !p.contains('\0')).ok_or(std::io::ErrorKind::InvalidInput)?;
            let identity = identity(name)?;
            Ok(Some(Existing { path, identity }))
        }

        /// A new, empty file, shared with nobody while it is open: until `ReplaceFile` gives it the
        /// old file's access-control list (with its attributes and named streams) it has the one
        /// its folder hands down, which may let in someone the old file does not.
        pub(super) fn stage(_old: &Existing, temp: &Path) -> std::io::Result<Option<File>> {
            use std::os::windows::fs::OpenOptionsExt as _;
            std::fs::OpenOptions::new().write(true).create_new(true).share_mode(0).open(temp).map(Some)
        }

        /// Put `temp` in the old file's place, unless that file is seen to have changed while the new
        /// one was written (the check and `ReplaceFile` are two calls: a file put there between
        /// them is replaced unseen).
        ///
        /// `ReplaceFile` refuses while another program holds the old file open without sharing its
        /// deletion; both files are then as they were, and the caller writes in place. It can also
        /// fail after it removed the old file (`ERROR_UNABLE_TO_MOVE_REPLACEMENT`), so what is
        /// done after a failure goes by what is there, not by the error.
        pub(super) fn swap(old: &Existing, temp: &Path) -> Result<Outcome, SwapError> {
            let (Some(replaced), Some(replacement)) = (old.path.to_str(), temp.to_str()) else { return Ok(Outcome::InPlace) };
            let changed = || std::io::Error::other("the file changed while it was being exported; nothing was replaced");
            if identity(replaced)? != old.identity {
                return Err(changed().into());
            }
            if winsafe::ReplaceFile(replaced, replacement, None, co::REPLACEFILE::WRITE_THROUGH).is_ok() {
                return Ok(Outcome::Replaced);
            }
            match identity(replaced) {
                Ok(now) if now == old.identity => Ok(Outcome::InPlace),
                Ok(_) => Err(changed().into()),
                Err(_) if !matches!(std::fs::symlink_metadata(&old.path), Err(err) if err.kind() == std::io::ErrorKind::NotFound) => {
                    Err(std::io::Error::other("the file could not be checked after its replacement failed; nothing more was done").into())
                }
                // The old file is gone and the new one still has its temporary name: give it the
                // old one's. It keeps the access-control list its folder handed down.
                Err(_) => match std::fs::rename(temp, &old.path) {
                    Ok(()) => {
                        log::warn!("{}: replaced, but its access-control list, attributes and streams could not be carried over", old.path.display());
                        Ok(Outcome::Replaced)
                    }
                    Err(err) => Err(SwapError {
                        error: std::io::Error::new(
                            err.kind(),
                            format!(
                                "the old file was removed and the new one could not be given its name ({err}); the export is at {}",
                                temp.display()
                            ),
                        ),
                        keep: true,
                    }),
                },
            }
        }
    }

    #[cfg(not(any(unix, windows)))]
    mod platform {
        use super::Outcome;
        use std::fs::File;
        use std::path::{Path, PathBuf};

        pub(super) struct Existing {
            pub(super) path: PathBuf,
        }

        pub(super) fn existing(_path: &Path) -> std::io::Result<Option<Existing>> {
            Ok(None)
        }

        pub(super) fn stage(_old: &Existing, _temp: &Path) -> std::io::Result<Option<File>> {
            Ok(None)
        }

        pub(super) fn swap(_old: &Existing, _temp: &Path) -> Result<Outcome, super::SwapError> {
            Ok(Outcome::InPlace)
        }
    }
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
pub fn plan_takes(e: &Engine, unsaved_dir: &Path, input_channels: usize) -> Vec<(TrackId, Vec<usize>, PathBuf)> {
    let dir = e.path.as_deref().and_then(|p| Path::new(p).parent()).unwrap_or(unsaved_dir);
    let s = e.session();
    let take_no = s.sources.len() + 1;
    s.tracks
        .iter()
        .filter(|t| t.mixer.record_arm && t.kind == TrackKind::Audio && !t.inactive)
        .map(|t| {
            let first = match &t.mixer.input {
                soundcraft_model::Route::Hardware(h) => {
                    h.trim_start_matches("In ").split(['-', ' ']).next().and_then(|n| n.parse::<usize>().ok()).map_or(0, |n| n.saturating_sub(1))
                }
                _ => 0,
            };
            let inputs = if t.mixer.input == soundcraft_model::Route::None {
                vec![crate::no_input::NO_INPUT_CHANNEL; t.channels()]
            } else {
                (0..t.channels()).map(|k| first.saturating_add(k) % input_channels.max(1)).collect()
            };
            let file = |n: usize| dir.join("Audio Files").join(format!("{}_{n:02}.wav", sanitize_name(&t.name)));
            let path = (take_no..take_no + 1_000).map(file).find(|p| !p.exists()).unwrap_or_else(|| file(take_no));
            (t.id, inputs, path)
        })
        .collect()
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
    /// #2144: the write fails part-way (a full disk): the old file is whole and nothing is left
    /// beside it. Only where exports are staged: elsewhere the writer is never called.
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux", target_os = "android", windows))]
    #[test]
    fn a_failed_export_leaves_the_old_file_as_it_was() {
        use std::io::Write as _;
        let dir = scratch("failed-write");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"long old contents").unwrap();
        let result = replace::replace_existing_with(&path, |file| {
            file.write_all(b"half of the n")?;
            Err(std::io::ErrorKind::StorageFull.into())
        });
        assert_eq!(result.err().map(|e| e.kind()), Some(std::io::ErrorKind::StorageFull));
        assert_eq!(std::fs::read(&path).unwrap(), b"long old contents");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file is left");
        // And when it succeeds, the new bytes are there, again with nothing beside them.
        assert!(matches!(replace::replace_existing(&path, b"new").unwrap(), replace::Outcome::Replaced));
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// A file that already has the temporary name is not this export's: the export fails and the
    /// file stays, as does the one that was to be replaced.
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux", target_os = "android", windows))]
    #[test]
    fn an_export_does_not_remove_a_file_that_has_its_temporary_name() {
        let dir = scratch("temp-taken");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"old").unwrap();
        let taken = dir.join("taken.part");
        std::fs::write(&taken, b"someone else's").unwrap();
        let result = replace::replace_existing_through(&path, &taken, |file| std::io::Write::write_all(file, b"new"));
        assert_eq!(result.err().map(|e| e.kind()), Some(std::io::ErrorKind::AlreadyExists));
        assert_eq!(std::fs::read(&taken).unwrap(), b"someone else's");
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// Access taken away from the file while its export is being written is not given back by
    /// the new file, which was made with the mode the old one had: nothing is replaced.
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux", target_os = "android"))]
    #[test]
    fn an_export_does_not_undo_a_mode_changed_while_it_was_written() {
        let dir = scratch("mode-changed");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let result = replace::replace_existing_with(&path, |file| {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            std::io::Write::write_all(file, b"new")
        });
        assert!(result.is_err_and(|e| e.to_string().contains("changed while it was being exported")));
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file is left");
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// A file its owner may not write (mode 0460: the group may) is not replaced by that owner
    /// just because the folder takes new files: the export is refused, as it was when exports
    /// were written in place.
    #[cfg(unix)]
    #[test]
    fn export_refuses_a_file_the_user_may_not_write_though_its_folder_takes_new_files() {
        let dir = scratch("not-writable");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"old contents").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o460)).unwrap();
        // Root may write it whatever its mode: there is nothing to refuse.
        if std::fs::OpenOptions::new().write(true).open(&path).is_ok() {
            let _ = std::fs::remove_dir_all(dir);
            return;
        }
        let result = write_file(path.to_str().unwrap(), b"new");
        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"old contents");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file is left");
        let _ = std::fs::remove_dir_all(dir);
    }
    /// Linux: a folder's default access-control list is handed down to the temporary file. The
    /// old file has none, so the file that takes its place has none either. Skipped where the
    /// scratch folder's file system keeps no access-control lists.
    #[cfg(target_os = "linux")]
    #[test]
    fn export_replacement_does_not_take_on_the_folders_default_access_control_list() {
        use rustix::fs::{XattrFlags, getxattr, setxattr};
        use std::os::unix::fs::MetadataExt as _;
        let dir = scratch("default-acl");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"long old contents").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o660)).unwrap();
        // Version 2, then (tag, permissions, id): the owner, user 65534 (read and write), the
        // owning group, the mask and everyone else.
        let mut acl = 2u32.to_le_bytes().to_vec();
        for (tag, perm, id) in [(1u16, 7u16, u32::MAX), (2, 6, 65_534), (4, 7, u32::MAX), (0x10, 7, u32::MAX), (0x20, 0, u32::MAX)] {
            acl.extend_from_slice(&tag.to_le_bytes());
            acl.extend_from_slice(&perm.to_le_bytes());
            acl.extend_from_slice(&id.to_le_bytes());
        }
        if setxattr(&dir, "system.posix_acl_default", &acl, XattrFlags::empty()).is_err() {
            let _ = std::fs::remove_dir_all(dir);
            return;
        }
        // The folder does hand it down: a new file gets an access-control list.
        let probe = dir.join("probe");
        std::fs::write(&probe, b"").unwrap();
        let mut buf = [0u8; 256];
        assert!(getxattr(&probe, "system.posix_acl_access", &mut buf[..]).is_ok(), "the folder's default list reaches new files");
        std::fs::remove_file(&probe).unwrap();
        let inode = std::fs::metadata(&path).unwrap().ino();
        write_file(path.to_str().unwrap(), b"new").unwrap();
        assert_ne!(std::fs::metadata(&path).unwrap().ino(), inode, "the file was replaced by a new one, not written in place");
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert!(getxattr(&path, "system.posix_acl_access", &mut buf[..]).is_err(), "the old file had no list, and neither has the new one");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o660);
        let _ = std::fs::remove_dir_all(dir);
    }
    /// The file that takes the old one's place has its owner, group and mode.
    #[cfg(unix)]
    #[test]
    fn export_replacement_keeps_owner_group_and_mode() {
        use std::os::unix::fs::MetadataExt as _;
        let dir = scratch("identity");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"long old contents").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o664)).unwrap();
        let carried = |p: &Path| {
            let m = std::fs::metadata(p).unwrap();
            (m.uid(), m.gid(), m.mode())
        };
        let before = carried(&path);
        write_file(path.to_str().unwrap(), b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(carried(&path), before);
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// A folder that takes no new file (here: read-only) can't hold the temporary file, so the
    /// export is written in place, as it always was: the same file, with the new bytes.
    #[cfg(unix)]
    #[test]
    fn export_into_a_folder_that_takes_no_new_file_is_written_in_place() {
        use std::os::unix::fs::MetadataExt as _;
        let dir = scratch("readonly-folder");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"old").unwrap();
        let inode = std::fs::metadata(&path).unwrap().ino();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let result = write_file(path.to_str().unwrap(), b"new");
        // Root is not held back by the folder's mode: there the file is replaced whole instead.
        let in_place = std::fs::metadata(&path).unwrap().ino() == inode;
        let probe = std::fs::File::create(dir.join("probe"));
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        result.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert!(in_place || probe.is_ok(), "replaced whole only where the folder took a new file");
        let _ = std::fs::remove_dir_all(dir);
    }
    /// Extended attributes (on Linux they hold access-control lists and security labels) come
    /// along. Skipped where the scratch folder's file system has none.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn export_replacement_keeps_extended_attributes() {
        const NAME: &str = "user.soundcraft.test";
        #[cfg(target_os = "linux")]
        let (set, get) = (
            |p: &Path| rustix::fs::setxattr(p, NAME, b"kept", rustix::fs::XattrFlags::empty()).is_ok(),
            |p: &Path| {
                let mut value = [0u8; 16];
                rustix::fs::getxattr(p, NAME, &mut value[..]).map(|n| String::from_utf8_lossy(&value[..n]).into_owned()).unwrap_or_default()
            },
        );
        #[cfg(target_os = "macos")]
        let (set, get) = (
            |p: &Path| std::process::Command::new("xattr").args(["-w", NAME, "kept"]).arg(p).status().is_ok_and(|s| s.success()),
            |p: &Path| {
                let out = std::process::Command::new("xattr").args(["-p", NAME]).arg(p).output().unwrap();
                String::from_utf8_lossy(&out.stdout).trim().to_string()
            },
        );
        let dir = scratch("xattr");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"old").unwrap();
        if !set(&path) {
            eprintln!("no extended attributes here; skipping");
            let _ = std::fs::remove_dir_all(dir);
            return;
        }
        write_file(path.to_str().unwrap(), b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(get(&path), "kept");
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// macOS: an access-control entry on the old file is on the file that takes its place.
    #[cfg(target_os = "macos")]
    #[test]
    fn export_replacement_keeps_the_macos_access_control_list() {
        use std::os::unix::fs::MetadataExt as _;
        let dir = scratch("macos-acl");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"old").unwrap();
        let granted = std::process::Command::new("chmod").args(["+a", "everyone allow read"]).arg(&path).status().is_ok_and(|s| s.success());
        if !granted {
            eprintln!("no access-control lists here; skipping");
            let _ = std::fs::remove_dir_all(dir);
            return;
        }
        let listed = |p: &Path| String::from_utf8_lossy(&std::process::Command::new("ls").arg("-le").arg(p).output().unwrap().stdout).into_owned();
        assert!(listed(&path).contains("everyone allow read"), "{}", listed(&path));
        let inode = std::fs::metadata(&path).unwrap().ino();
        write_file(path.to_str().unwrap(), b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_ne!(std::fs::metadata(&path).unwrap().ino(), inode, "replaced whole, not written in place");
        assert!(listed(&path).contains("everyone allow read"), "{}", listed(&path));
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// Windows: an access-control entry of the old file's own (not inherited from the folder) is
    /// on the file that takes its place.
    #[cfg(windows)]
    #[test]
    fn export_replacement_keeps_the_access_control_list() {
        let dir = scratch("acl");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"long old contents").unwrap();
        let icacls = |args: &[&str]| {
            let out = std::process::Command::new("icacls").arg(&path).args(args).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        // The well-known SID of Anonymous Logon: an entry no folder hands down by default.
        icacls(&["/grant", "*S-1-5-7:(R)"]);
        let before = icacls(&[]);
        assert!(before.contains("ANONYMOUS LOGON") || before.contains("S-1-5-7"), "{before}");
        write_file(path.to_str().unwrap(), b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(icacls(&[]), before);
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
