use super::render::sanitize_name;
use super::{
    Arc, AudioBuffer, ChannelFormat, Clip, Engine, EngineError, FileFormat, OsStr, Path, PathBuf, Result, Samples, Session, Source, SourceAudio,
    SourceId, TrackId, TrackKind, Value, file_found, file_key, json, read_file, stored_path,
};

/// Largest import we accept (samples per channel × channels), ~4 GiB of f32. A 32-bit process (the
/// browser) has less address space: 1 GiB there, as much as a session bundle may hold.
pub(crate) const MAX_IMPORT_SAMPLES: usize = if cfg!(target_pointer_width = "32") { 1 << 28 } else { 1 << 30 };

/// The most audio read from files that one session holds in memory (frames × channels), so that
/// several small compressed files can't add up to more than one may. Audio past it plays from disk
/// where it can. Audio that plays from disk doesn't count.
const MAX_SESSION_AUDIO_SAMPLES: u64 = MAX_IMPORT_SAMPLES as u64;

#[cfg(test)]
thread_local! {
    static TEST_SESSION_AUDIO: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// [`MAX_SESSION_AUDIO_SAMPLES`], or less in a test.
fn session_audio_limit() -> u64 {
    #[cfg(test)]
    if let Some(n) = TEST_SESSION_AUDIO.with(std::cell::Cell::get) {
        return n;
    }
    MAX_SESSION_AUDIO_SAMPLES
}

/// Lowers this thread's [`session_audio_limit`] until dropped.
#[cfg(test)]
pub(crate) struct SessionAudioLimit;

#[cfg(test)]
impl SessionAudioLimit {
    pub(crate) fn set(samples: u64) -> SessionAudioLimit {
        TEST_SESSION_AUDIO.with(|l| l.set(Some(samples)));
        SessionAudioLimit
    }
}

#[cfg(test)]
impl Drop for SessionAudioLimit {
    fn drop(&mut self) {
        TEST_SESSION_AUDIO.with(|l| l.set(None));
    }
}

fn buffer_samples(buf: &AudioBuffer) -> u64 {
    buf.channels.iter().fold(0, |n, ch| n.saturating_add(ch.len() as u64))
}

/// The decoded audio a session holds in memory. Several sources can share one decoded file, which
/// counts once.
#[derive(Debug, Default)]
pub(crate) struct DecodedAudioUse {
    seen: std::collections::HashSet<usize>,
    samples: u64,
}

impl DecodedAudioUse {
    pub(crate) fn from_session(s: &Session) -> Self {
        let mut held = Self::default();
        for audio in s.pool.ids().filter_map(|id| s.pool.get(id)) {
            held.charge_source(audio);
        }
        held
    }

    /// Counts `audio`, which has to stay alive as long as this does.
    pub(crate) fn charge_source(&mut self, audio: &Arc<SourceAudio>) {
        if self.seen.insert(Arc::as_ptr(audio) as usize) {
            self.charge_buffer(&audio.buffer);
        }
    }

    pub(crate) fn charge_buffer(&mut self, buf: &AudioBuffer) {
        self.samples = self.samples.saturating_add(buffer_samples(buf));
    }

    /// How many more samples the session may hold in memory.
    pub(crate) fn remaining(&self) -> u64 {
        session_audio_limit().saturating_sub(self.samples)
    }
}

/// How many more samples `s` may hold in memory: what an import into it may decode there.
pub fn remaining_decoded_audio(s: &Session) -> u64 {
    DecodedAudioUse::from_session(s).remaining()
}

/// What of `room` goes to audio that can play from disk too. The last quarter of the limit is kept for
/// what has to be in memory: an impulse response, a sample, a compressed file.
pub(super) fn room_beside_disk(room: u64) -> u64 {
    room.saturating_sub(session_audio_limit() / 4)
}

/// `max` samples, or `room` when that is less, with why audio past it is refused.
pub(crate) fn limit_within(room: u64, max: usize, why: &'static str) -> (usize, &'static str) {
    match usize::try_from(room) {
        Ok(room) if room < max => (room, NO_ROOM),
        _ => (max, why),
    }
}

/// Why audio is refused that would fit in a session holding less.
const NO_ROOM: &str = "too large to hold in memory with the audio already in the session";

/// Decodes a file that has to be held in memory whole, into a session with `room` left for it.
pub(crate) fn decode_whole(bytes: &[u8], ext: Option<&str>, room: u64) -> std::result::Result<(craft_audio::AudioInfo, AudioBuffer), String> {
    let (limit, why) = limit_within(room, MAX_IMPORT_SAMPLES, "");
    craft_audio::decode_with(bytes, ext, &craft_audio::DecodeOptions::default().with_max_samples(limit as u64)).map_err(|err| match err {
        craft_audio::AudioError::TooLarge(reason) if why == NO_ROOM => size_refusal(&reason, why).to_owned(),
        _ => err.to_string(),
    })
}

/// `why`, unless `reason`, the decoder's, says that the computer has no memory left for the audio:
/// then the session's own limit isn't what refuses it.
fn size_refusal<'a>(reason: &str, why: &'a str) -> &'a str {
    if reason.starts_with("cannot allocate") { "too large for the memory this computer has left" } else { why }
}

#[cfg(test)]
thread_local! {
    static TEST_IMPORT_LIMIT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// How many imports on this thread read their file whole before decoding it.
    pub(crate) static WHOLE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
thread_local! {
    static TEST_RESAMPLE_CAP: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// The most frames per channel an in-memory rate conversion gives
/// ([`soundcraft_dsp::offline::MAX_OFFLINE_SAMPLES`]; less in a test). Audio that would be longer
/// at the session rate is never converted in memory, where the rest would be cut off.
fn resample_cap() -> usize {
    #[cfg(test)]
    if let Some(n) = TEST_RESAMPLE_CAP.with(std::cell::Cell::get) {
        return n;
    }
    soundcraft_dsp::offline::MAX_OFFLINE_SAMPLES
}

/// Whether `frames` per channel of `channels` at `from` Hz fit in memory at `rate`: within
/// `limit` samples, and, when the rate changes, within [`resample_cap`] frames per channel.
fn holds(frames: f64, channels: f64, from: u32, rate: u32, limit: usize) -> bool {
    let out = frames * f64::from(rate) / f64::from(from.max(1));
    out * channels <= limit as f64 && (from == rate || out <= resample_cap() as f64)
}

/// The most samples an import may decode into memory: [`MAX_IMPORT_SAMPLES`], or less in a test.
fn import_limit() -> usize {
    #[cfg(test)]
    if let Some(n) = TEST_IMPORT_LIMIT.with(std::cell::Cell::get) {
        return n;
    }
    MAX_IMPORT_SAMPLES
}

/// Lowers this thread's [`import_limit`] until dropped, so a test can import a "long" file of a few seconds.
#[cfg(test)]
pub(crate) struct ImportLimit;

#[cfg(test)]
impl ImportLimit {
    pub(crate) fn set(samples: usize) -> ImportLimit {
        TEST_IMPORT_LIMIT.with(|l| l.set(Some(samples)));
        ImportLimit
    }
}

#[cfg(test)]
impl ImportLimit {
    /// Also lowers this thread's [`resample_cap`] until dropped.
    pub(crate) fn with_resample_cap(self, frames: usize) -> ImportLimit {
        TEST_RESAMPLE_CAP.with(|l| l.set(Some(frames)));
        self
    }
}

#[cfg(test)]
impl Drop for ImportLimit {
    fn drop(&mut self) {
        TEST_IMPORT_LIMIT.with(|l| l.set(None));
        TEST_RESAMPLE_CAP.with(|l| l.set(None));
    }
}

/// The most a file's audio may grow when converted to the session rate. Sessions run at 8 kHz to
/// 768 kHz (96×); past this a file is lying about its rate, and converting a few kilobytes would
/// otherwise allocate and filter hundreds of megabytes.
const MAX_RATE_EXPANSION: u32 = 128;

/// Why [`at_rate`] refused a conversion.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RateError {
    /// The converted audio would hold more samples than the limit.
    TooLarge,
    /// There isn't the memory for the converted audio and its waveform.
    Memory,
    /// The file's rate is so far below the session's that converting would grow it past [`MAX_RATE_EXPANSION`].
    Ratio { from: u32, to: u32 },
}

impl RateError {
    /// The refusal as a sentence: `size` says what a size refusal means to the caller.
    pub(crate) fn message(&self, size: &str) -> String {
        match self {
            RateError::TooLarge => size.to_string(),
            RateError::Memory => "not enough memory".to_string(),
            RateError::Ratio { from, to } => {
                format!("its {from} Hz sample rate is too low to convert to the session's {to} Hz (at most {MAX_RATE_EXPANSION}-fold)")
            }
        }
    }
}

/// Whether there is memory left to convert `buf` to `rate` and draw its waveform, neither of which
/// can fail without ending the process. Reserved and given back, so this is an answer for now.
fn memory_for(buf: &AudioBuffer, rate: u32) -> bool {
    let from = buf.sample_rate.max(1);
    let frames = soundcraft_dsp::offline::resampled_len(buf.frames(), from, rate);
    // The waveform takes less than a byte a sample, the converted audio four.
    let bytes = frames.saturating_mul(if from == rate { 1 } else { 5 });
    // A channel at a time, as they are allocated: `collect` drops them all if one fails.
    let reserved: std::result::Result<Vec<Vec<u8>>, _> = buf
        .channels
        .iter()
        .map(|_| {
            let mut v = Vec::new();
            v.try_reserve_exact(bytes).map(|()| v)
        })
        .collect();
    reserved.is_ok()
}

/// `buf` converted to `rate`, unless it would then hold more than `limit` samples, be longer than
/// the in-memory conversion gives ([`resample_cap`]: it would be cut short), or grow more than
/// [`MAX_RATE_EXPANSION`]-fold: a file with a tiny sample rate grows by orders of magnitude.
pub(crate) fn at_rate(mut buf: AudioBuffer, rate: u32, limit: usize) -> std::result::Result<AudioBuffer, RateError> {
    let from = buf.sample_rate.max(1);
    // widened integers: dividing first would truncate 128.86-fold down to 128
    if u64::from(rate) > u64::from(from) * u64::from(MAX_RATE_EXPANSION) {
        return Err(RateError::Ratio { from, to: rate });
    }
    if !holds(buf.frames() as f64, buf.num_channels() as f64, from, rate, limit) {
        return Err(RateError::TooLarge);
    }
    // A decoder's buffers grow by doubling, so up to half of what they hold is spare.
    buf.channels.iter_mut().for_each(Vec::shrink_to_fit);
    if !memory_for(&buf, rate) {
        return Err(RateError::Memory);
    }
    if from != rate {
        buf.channels = soundcraft_dsp::offline::resample(&buf.channels, from, rate);
        buf.sample_rate = rate;
    }
    Ok(buf)
}

/// A relative `Audio Files/` path no other source in `s` already uses.
fn unique_audio_rel(s: &Session, stem: &str) -> String {
    let stem = sanitize_name(stem);
    let (plain, prefix) = (format!("Audio Files/{stem}.wav"), format!("Audio Files/{stem}-"));
    let used: std::collections::HashSet<u64> = s
        .sources
        .iter()
        .filter_map(|src| {
            if src.path == plain {
                return Some(1);
            }
            let n = src.path.strip_prefix(&prefix)?.strip_suffix(".wav")?;
            n.parse().ok().filter(|i: &u64| *i > 1 && i.to_string() == n)
        })
        .collect();
    match (1..).find(|i| !used.contains(i)) {
        Some(n) if n > 1 => format!("{prefix}{n}.wav"),
        _ => plain,
    }
}

/// Register decoded audio as a new source. Resamples to the session rate if needed.
pub fn add_source(s: &mut Session, name: &str, mut buf: AudioBuffer, path: Option<&str>, format: FileFormat) -> SourceId {
    let sr = s.sample_rate.hz();
    if buf.sample_rate != sr && buf.sample_rate > 0 {
        buf.channels = soundcraft_dsp::offline::resample(&buf.channels, buf.sample_rate, sr);
        buf.sample_rate = sr;
    }
    add_source_audio(s, name, Arc::new(SourceAudio::new(buf)), path, format)
}

/// Register audio already at the session rate, with its peaks built, as a new source.
pub(super) fn add_source_audio(s: &mut Session, name: &str, audio: Arc<SourceAudio>, path: Option<&str>, format: FileFormat) -> SourceId {
    let id = SourceId(s.alloc());
    let stem = Path::new(name).file_stem().and_then(OsStr::to_str).unwrap_or(name).to_string();
    let stored = match path {
        Some(p) => p.to_string(),
        None => unique_audio_rel(s, &stem),
    };
    s.sources.push(Source {
        id,
        name: stem.clone(),
        path: stored,
        channels: audio.buffer.num_channels(),
        // (a file played from disk holds no samples in memory: its length comes from the file)
        frames: soundcraft_mix::source_frames(&audio) as u64,
        sample_rate: s.sample_rate.hz(),
        format,
        media_identity: None,
        original_media_identity: None,
        reference: Default::default(),
        time_reference: 0,
        unsaved: true,
    });
    s.pool.insert(id, audio);
    id
}

/// A BWF time stamp (samples at the file's rate) at the session's rate, as the audio is resampled.
pub(crate) fn stamp_at_rate(stamp: u64, file_rate: u32, session_rate: u32) -> u64 {
    if file_rate == 0 || file_rate == session_rate {
        return stamp;
    }
    let (from, to) = (u128::from(file_rate), u128::from(session_rate));
    u64::try_from((u128::from(stamp) * to + from / 2) / from).unwrap_or(u64::MAX)
}

/// An audio file decoded, resampled to a session rate and given its waveform peaks: everything an
/// import costs except placing the clip. Making one needs no engine, so the app makes it on a
/// worker thread ([`decode_import`]) and hands it over with [`Engine::offer_import`] before it
/// runs `file.import_audio`, which then only places the clip (issue #597).
#[derive(Debug, Clone)]
pub struct DecodedImport {
    pub(crate) key: PathBuf,
    pub(crate) rate: u32,
    /// The file's format and its time stamp at `rate`.
    metadata: (FileFormat, u64),
    pub(crate) audio: Arc<SourceAudio>,
    /// The file the session plays from instead of holding its audio: the imported file itself
    /// ([`decode_link`]), or its copy in a Media Folder ([`decode_into`]).
    pub(crate) link: Option<Link>,
    /// The Media Folder its audio is copied to ([`decode_into`]), and the copy, which has no name
    /// there until [`MediaCopy::publish`]. Shared by the import's clones: the first placed takes it
    /// to publish, and dropping the last copy of an import never placed leaves nothing there.
    #[cfg(any(unix, windows))]
    copy: Option<(PathBuf, Arc<std::sync::Mutex<Option<MediaCopy>>>)>,
    /// The file the audio was converted into when it was too long to hold in memory
    /// ([`LargeImport`]); the source plays that file from disk. Declared after `audio`, which
    /// holds the file open, so that it is closed before an unplaced file is removed.
    converted: Option<Arc<Converted>>,
}

/// What an import does with the audio of its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportTo<'a> {
    /// Copies it into the session.
    Session,
    /// Plays it from where it is.
    Link,
    /// Copies it into this Media Folder, and plays it from there.
    MediaFolder(&'a Path),
}

/// Audio on its way into a Media Folder. Dropping it leaves nothing there.
#[cfg(any(unix, windows))]
pub(crate) type MediaCopy = craft_media_catalog::PendingWave;

/// A file a session plays from where it is.
#[derive(Debug, Clone)]
pub(crate) struct Link {
    /// Its full path.
    pub(super) path: String,
    /// Only recordings with an embedded identity in a Media Folder can be relocated.
    identity: Option<soundcraft_model::MediaIdentity>,
    digest: [u8; 32],
}

impl Link {
    /// The file of a recording in a Media Folder.
    #[cfg(any(unix, windows))]
    pub(super) fn to_wave(wave: &craft_media_catalog::PublishedWave) -> Result<Link> {
        let path = Self::storable(&wave.path)?;
        Ok(Link { path: path.to_owned(), identity: Some(soundcraft_model::MediaIdentity::BroadcastWave(wave.umid)), digest: wave.digest })
    }

    /// `file` as a session stores a link to it, or why a session couldn't open the same file
    /// from what it stores: as for any link ([`decode_link`]).
    #[cfg(any(unix, windows))]
    pub(super) fn storable(file: &Path) -> Result<&str> {
        let path = file.to_str().ok_or_else(|| EngineError::Io(format!("{}: its name isn't valid Unicode", file.display())))?;
        if stored_path(path, file).as_deref() != Ok(file) {
            return Err(EngineError::Io(format!("{path}: the session cannot preserve this path")));
        }
        Ok(path)
    }

    /// Makes `src` play from the file.
    pub(super) fn attach(self, src: &mut Source) {
        src.unsaved = false;
        src.reference.external = true;
        src.reference.location = Some(Ok(PathBuf::from(&self.path)));
        src.path = self.path;
        src.media_identity = self.identity;
        src.reference.digest = Some(self.digest);
    }

    /// Why a session couldn't open the file again ([`stored_path`]).
    pub(crate) fn refusal(&self, session: Option<&str>) -> Option<String> {
        if self.identity.is_some() {
            return None;
        }
        stored_path(&self.path, Path::new(session.unwrap_or_default())).err()
    }
}

/// A file an import converted into: removed once the last copy of its [`DecodedImport`] is dropped
/// without the clip being placed (the import failed, was cancelled, or was decoded again for
/// another session), so no file that nothing plays is left in a session's folder.
#[derive(Debug)]
struct Converted {
    path: PathBuf,
    placed: std::sync::atomic::AtomicBool,
}

impl Converted {
    fn new(path: PathBuf) -> Arc<Converted> {
        Arc::new(Converted { path, placed: std::sync::atomic::AtomicBool::new(false) })
    }
}

impl Drop for Converted {
    fn drop(&mut self) {
        if !self.placed.load(std::sync::atomic::Ordering::Acquire) {
            super::remove_written(&self.path);
        }
    }
}

impl DecodedImport {
    /// What it was made for.
    pub(crate) fn to(&self) -> ImportTo<'_> {
        #[cfg(any(unix, windows))]
        if let Some((folder, _)) = &self.copy {
            return ImportTo::MediaFolder(folder);
        }
        if self.link.is_some() { ImportTo::Link } else { ImportTo::Session }
    }

    /// Whether `s` has room in memory for its audio.
    pub(crate) fn fits(&self, s: &Session) -> bool {
        buffer_samples(&self.audio.buffer) <= remaining_decoded_audio(s)
    }

    /// The copy to publish once its clip is placed. An error when a clone of this import already
    /// took it (or dropped it with a failed import): its file in the Media Folder may be gone, so
    /// the file has to be imported again.
    #[cfg(any(unix, windows))]
    pub(crate) fn take_copy(&mut self) -> Result<Option<MediaCopy>> {
        let Some((_, copy)) = self.copy.take() else { return Ok(None) };
        let taken = copy.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        taken.map(Some).ok_or_else(|| EngineError::Io("its copy in the Media Folder was already used: import the file again".into()))
    }

    /// Frames at the session rate it was decoded for.
    pub fn frames(&self) -> usize {
        soundcraft_mix::source_frames(&self.audio)
    }
}

/// Where an import too long to hold in memory is converted to (issue #675): a WAV file in a
/// session's `Audio Files` folder, written a block at a time and then played from disk, as a long
/// take is.
#[derive(Clone, Debug)]
pub struct LargeImport {
    /// The folder the file is written into.
    pub dir: PathBuf,
    /// The folder holds a never-saved session's media, which is unsaved work: it is made
    /// owner-only, as the autosaves and takes are.
    pub owner_only: bool,
    /// Set (from any thread) to stop a conversion: it stops within a block, removes the part
    /// written and fails as cancelled.
    pub cancel: Arc<std::sync::atomic::AtomicBool>,
    /// The files the session names in that folder, on disk or missing: none of them is a name for the new file.
    pub named: std::collections::HashSet<String>,
}

impl LargeImport {
    /// The `Audio Files` folder of `e`'s session. A session never saved has no
    /// folder of its own: it uses `unsaved_dir` (the folder the app records such a session's takes
    /// into), and with none there is nowhere to convert to.
    pub fn for_session(e: &Engine, unsaved_dir: Option<&Path>) -> Option<LargeImport> {
        let (dir, owner_only) = match e.path.as_deref().and_then(|p| Path::new(p).parent()) {
            Some(d) => (d.to_path_buf(), false),
            None => (unsaved_dir?.to_path_buf(), true),
        };
        let named = super::named_files(e.session(), &dir);
        Some(LargeImport { dir: dir.join("Audio Files"), owner_only, cancel: Arc::default(), named })
    }
}

/// Reads and decodes the audio file at `path` for a session at `rate`. Thread-safe and slow (the
/// whole file is read, decoded, resampled and given peaks): run it off the UI thread. A file too
/// long to hold in memory is refused; [`decode_import_into`] converts one instead. `room` is how many
/// samples the session may still hold ([`remaining_decoded_audio`]).
pub fn decode_import(path: &str, rate: u32, room: u64) -> Result<DecodedImport> {
    decode_import_into(path, rate, room, None)
}

/// [`decode_import`], except that a file whose audio would not fit in memory at `rate` is decoded
/// a block at a time into a WAV file in `large`'s folder, and played from there. Short files are
/// decoded into memory exactly as [`decode_import`] does; a file that does not say how long it is
/// is decoded a block at a time into memory until it outgrows the limit, and then into the file.
pub fn decode_import_into(path: &str, rate: u32, room: u64, large: Option<&LargeImport>) -> Result<DecodedImport> {
    let room = if large.is_some() { room_beside_disk(room) } else { room };
    let limit = limit_within(room, import_limit(), "");
    let name = Path::new(path).file_name().and_then(OsStr::to_str).unwrap_or("Audio");
    let key = file_key(Path::new(path));
    let streamed = |hold: bool, large: &LargeImport| -> Result<DecodedImport> {
        let (info, audio, file) = decode_streaming(Path::new(path), name, rate, limit, large, hold)?;
        Ok(DecodedImport {
            key: key.clone(),
            rate,
            metadata: metadata(&info, rate),
            audio,
            link: None,
            #[cfg(any(unix, windows))]
            copy: None,
            converted: file.map(Converted::new),
        })
    };
    if let Some(large) = large {
        match length_at(Path::new(path), rate, limit.0) {
            Length::TooLong => return streamed(false, large),
            Length::Unknown => return streamed(true, large),
            Length::Fits => {}
        }
    }
    #[cfg(test)]
    WHOLE_READS.with(|n| n.set(n.get() + 1));
    let bytes = read_file(path)?;
    match (decode_in_memory(name, &bytes, rate, limit), large) {
        (Ok((info, audio)), _) => Ok(DecodedImport {
            key,
            rate,
            metadata: metadata(&info, rate),
            audio,
            link: None,
            #[cfg(any(unix, windows))]
            copy: None,
            converted: None,
        }),
        // It turned out longer than its header said: convert it after all.
        (Err(Decoded::TooLarge(_)), Some(large)) => {
            drop(bytes);
            streamed(false, large)
        }
        (Err(e), _) => Err(e.into()),
    }
}

/// Why an in-memory decode failed: the audio is too long to hold in memory, or anything else.
enum Decoded {
    TooLarge(String),
    Failed(EngineError),
}

impl From<Decoded> for EngineError {
    fn from(d: Decoded) -> EngineError {
        match d {
            Decoded::TooLarge(why) => EngineError::Io(why),
            Decoded::Failed(e) => e,
        }
    }
}

/// [`decode_import`], with the audio written to one of the Media Folders as a recording with an
/// identity of its own, for the session to play from there. The file at `path` is only read.
#[cfg(any(unix, windows))]
pub fn decode_into(path: &str, rate: u32, room: u64, folders: &super::managed::Settings, folder: &Path) -> Result<DecodedImport> {
    folders.check_destination(folder)?;
    let file = Path::new(path);
    let name = file.file_name().and_then(OsStr::to_str).unwrap_or("Audio");
    // A copy is written whole from memory, so a file too long to hold there is refused up front,
    // before it is read, and the session import (which converts it to disk) is offered instead.
    let too_long = || EngineError::Io(format!("{name}: too long to copy into a Media Folder; import it into the session instead"));
    let limit = limit_within(room, import_limit(), "");
    if matches!(length_at(file, rate, limit.0), Length::TooLong) {
        return Err(too_long());
    }
    let bytes = read_file(path)?;
    let (info, audio) = decode_in_memory(name, &bytes, rate, limit).map_err(|d| match d {
        Decoded::TooLarge(_) => too_long(),
        Decoded::Failed(e) => e,
    })?;
    drop(bytes);
    let time_reference = metadata(&info, rate).1;
    let mut bwf = info.bwf.unwrap_or_default();
    bwf.time_reference = time_reference;
    let wave = craft_media_catalog::ManagedWave::new(file.file_stem().and_then(OsStr::to_str).unwrap_or("Audio"));
    let copy = wave.prepare(folder, &audio.buffer, bwf, Some(info.layout)).map_err(|err| EngineError::Io(err.to_string()))?;
    let link = Link::to_wave(copy.output())?;
    Ok(DecodedImport {
        key: file_key(file),
        rate,
        metadata: (FileFormat::Wav, time_reference),
        audio,
        link: Some(link),
        copy: Some((folder.to_owned(), Arc::new(std::sync::Mutex::new(Some(copy))))),
        converted: None,
    })
}

/// [`decode_import`], for a file the session is to play from where it is. One in a Media Folder
/// with an identity is found again by it.
#[cfg(any(unix, windows))]
pub fn decode_link(path: &str, rate: u32, room: u64, folders: &super::managed::Settings) -> Result<DecodedImport> {
    let full = std::path::absolute(path).map_err(|err| EngineError::Io(format!("{path}: {err}")))?;
    let stored = full.to_str().ok_or_else(|| EngineError::Io(format!("{path}: its name isn't valid Unicode")))?.to_owned();
    crate::file_access::check_read(&full).map_err(EngineError::Io)?;
    if stored_path(&stored, &full).as_deref() != Ok(full.as_path()) {
        return Err(EngineError::Io(format!("{path}: the session cannot preserve this linked path")));
    }
    let identity = super::managed::identify(&full, folders);
    let want = super::managed::Want { rate, hold: super::Hold { whole: false, room }, overviews: None };
    let loaded = super::managed::load(&full, identity.as_ref(), None, want)?;
    Ok(DecodedImport {
        key: file_key(&full),
        rate,
        metadata: loaded.metadata,
        audio: loaded.audio,
        link: Some(Link { path: stored, identity, digest: loaded.digest }),
        #[cfg(any(unix, windows))]
        copy: None,
        converted: None,
    })
}

pub(super) fn metadata(info: &craft_audio::AudioInfo, rate: u32) -> (FileFormat, u64) {
    (FileFormat::of(info), info.bwf.as_ref().map_or(0, |b| stamp_at_rate(b.time_reference, info.sample_rate, rate)))
}

/// A movie read off the UI thread: what its picture is and its soundtrack decoded, resampled to a session rate and
/// given its waveform peaks, or why either is missing. Everything a movie import costs except placing the clips.
/// The app makes it on a worker thread ([`prepare_movie`]) and hands it over with [`Engine::offer_movie`] before
/// it runs `file.import_video`, which then only places.
#[derive(Debug, Clone)]
pub struct PreparedMovie {
    pub(crate) key: PathBuf,
    pub(crate) rate: u32,
    /// The file's [`movie_stamp`](super::movie_stamp) before it was read: an offer is placed only while the file still has it.
    pub(crate) stamp: Option<super::MovieStamp>,
    pub(crate) picture: std::result::Result<soundcraft_video::MovieInfo, String>,
    pub(crate) audio: Result<(craft_audio::AudioInfo, Arc<SourceAudio>)>,
}

impl PreparedMovie {
    /// Whether the file has neither a readable picture nor audio: importing it fails.
    pub fn is_empty(&self) -> bool {
        self.picture.is_err() && self.audio.is_err()
    }

    /// Whether the file at `path` still has the stamp it had before this was read from it. A file that can no
    /// longer be opened has none: placing an offer opens nothing, and a file closed to reading since is not imported.
    pub(crate) fn read_from_the_file_as_it_is(&self, path: &Path) -> bool {
        self.stamp.is_some() && self.stamp == super::movie_stamp(path)
    }
}

/// The name a movie's soundtrack is imported under: the movie's, as an audio file.
pub(crate) fn soundtrack_name(path: &str) -> String {
    let stem = Path::new(path).file_stem().and_then(OsStr::to_str).unwrap_or("Video");
    let ext = Path::new(path).extension().and_then(OsStr::to_str).unwrap_or("mp4").to_ascii_lowercase();
    format!("{stem} audio.{}", if ext == "mov" { "mp4" } else { ext.as_str() })
}

/// Reads the movie at `path` and prepares it for a session at `rate`. Thread-safe and slow (the whole file is
/// read and its soundtrack decoded): run it off the UI thread. Fails only when the file cannot be read.
/// `room` is as for [`decode_import`]: a soundtrack larger than that is left out, and the movie says why.
pub fn prepare_movie(path: &str, rate: u32, room: u64) -> Result<PreparedMovie> {
    // The file's name and stamp are taken before the read, name first: a file that changes while it is read has
    // another stamp when it is placed, and a link pointed at another file meanwhile names another file by then, so
    // the bytes read are never offered under the name of a file they are not of.
    let key = super::file_key(Path::new(path));
    let stamp = super::movie_stamp(Path::new(path));
    let bytes = read_file(path)?;
    Ok(PreparedMovie { key, stamp, ..prepare_movie_bytes(path, bytes, rate, room) })
}

/// [`prepare_movie`] for a movie already in memory.
pub(crate) fn prepare_movie_bytes(path: &str, bytes: Vec<u8>, rate: u32, room: u64) -> PreparedMovie {
    let bytes: Arc<[u8]> = bytes.into();
    let picture = soundcraft_video::Movie::open(Arc::clone(&bytes)).map(|m| m.info().clone()).map_err(|e| e.to_string());
    let audio = decode_in_memory(&soundtrack_name(path), &bytes, rate, limit_within(room, import_limit(), "")).map_err(EngineError::from);
    PreparedMovie { key: file_key(Path::new(path)), rate, stamp: None, picture, audio }
}

/// Place a prepared movie's soundtrack on a new audio track, as `import_audio_bytes` does. Refused when the session
/// holds more by now than it did when the movie was read, and has no room for it any more.
pub(crate) fn place_soundtrack(e: &mut Engine, path: &str, info: &craft_audio::AudioInfo, audio: Arc<SourceAudio>, at: Samples) -> Result<Value> {
    if buffer_samples(&audio.buffer) > remaining_decoded_audio(e.session()) {
        return Err(EngineError::Io(NO_ROOM.into()));
    }
    let metadata = metadata(info, e.session().sample_rate.hz());
    place_import(e, &soundtrack_name(path), metadata, audio, Some(path), None, at)
}

/// `limit` is from [`limit_within`].
fn decode_in_memory(
    name: &str,
    bytes: &[u8],
    rate: u32,
    (limit, full): (usize, &str),
) -> std::result::Result<(craft_audio::AudioInfo, Arc<SourceAudio>), Decoded> {
    let ext = Path::new(name).extension().and_then(OsStr::to_str).map(str::to_ascii_lowercase);
    let opts = craft_audio::DecodeOptions::default().with_max_samples(limit as u64);
    let (info, buf) = craft_audio::decode_with(bytes, ext.as_deref(), &opts).map_err(|err| match err {
        craft_audio::AudioError::TooLarge(reason) if !full.is_empty() => Decoded::TooLarge(format!("{name}: {}", size_refusal(&reason, full))),
        craft_audio::AudioError::TooLarge(_) => Decoded::TooLarge(format!("{name}: {err}")),
        _ => Decoded::Failed(EngineError::Io(format!("{name}: {err}"))),
    })?;
    let buf = at_rate(buf, rate, limit).map_err(|e| {
        let why = format!("{name}: {}", e.message(if full.is_empty() { "file is too large to import" } else { full }));
        if matches!(e, RateError::Ratio { .. }) { Decoded::Failed(EngineError::Io(why)) } else { Decoded::TooLarge(why) }
    })?;
    if buf.frames() == 0 {
        return Err(Decoded::Failed(EngineError::Io(format!("{name}: no audio"))));
    }
    Ok((info, Arc::new(SourceAudio::new(buf))))
}

/// What a file's header says about the length of its audio at a session rate.
enum Length {
    /// It fits within the limit, or the file can't be read a block at a time.
    Fits,
    TooLong,
    /// The file does not say.
    Unknown,
}

/// The browser has no files to convert into: imports there decode into memory, as before.
#[cfg(target_arch = "wasm32")]
fn length_at(_: &Path, _: u32, _: usize) -> Length {
    Length::Fits
}

#[cfg(target_arch = "wasm32")]
fn decode_streaming(
    _: &Path,
    name: &str,
    _: u32,
    _: (usize, &str),
    _: &LargeImport,
    _: bool,
) -> Result<(craft_audio::AudioInfo, Arc<SourceAudio>, Option<PathBuf>)> {
    Err(EngineError::Io(format!("{name}: file is too large to import in the browser")))
}

/// What the file at `path` says, before any decoding, about whether its audio at `rate` holds
/// more than the `limit` samples an import may decode into memory.
#[cfg(not(target_arch = "wasm32"))]
fn length_at(path: &Path, rate: u32, limit: usize) -> Length {
    let Ok(file) = super::open_read(path) else { return Length::Fits };
    // More bytes than the limit's samples would take: too big to read whole before decoding, so
    // it is decoded a block at a time (and still held in memory if its audio turns out to fit).
    let bytes = file.metadata().map_or(0, |m| m.len());
    let ext = path.extension().and_then(OsStr::to_str).map(str::to_ascii_lowercase);
    let Ok(dec) = craft_audio::Decoder::open(Arc::new(file), ext.as_deref(), &craft_audio::DecodeOptions::default()) else { return Length::Fits };
    let info = dec.info();
    if info.sample_rate == 0 {
        return Length::Fits;
    }
    let channels = f64::from(info.channels.max(1));
    // The decoder holds the audio at the file's own rate before it is converted: past the limit
    // there, it can't be decoded into memory whatever its length at the session rate.
    if dec.length_known() && (info.frames as f64 * channels > limit as f64 || !holds(info.frames as f64, channels, info.sample_rate, rate, limit)) {
        return Length::TooLong;
    }
    if !dec.length_known() || bytes as f64 > limit as f64 * 4.0 {
        return Length::Unknown;
    }
    Length::Fits
}

/// A new file in `dir` named after `stem`, never one that exists already or is in `named`.
#[cfg(not(target_arch = "wasm32"))]
fn new_wav(dir: &Path, stem: &str, named: &std::collections::HashSet<String>) -> Result<(PathBuf, super::OpenFile)> {
    let stem = sanitize_name(stem);
    for n in 1..=10_000u32 {
        let path = if n == 1 { dir.join(format!("{stem}.wav")) } else { dir.join(format!("{stem}-{n}.wav")) };
        if path.file_name().and_then(OsStr::to_str).is_some_and(|name| named.contains(&super::fold_case(name))) {
            continue;
        }
        if let Some(f) = super::create_new_file(&path)? {
            return Ok((path, f));
        }
    }
    Err(EngineError::Io(format!("{}: too many files named {stem}", dir.display())))
}

/// What a cancelled conversion fails with.
#[cfg(not(target_arch = "wasm32"))]
const CANCELLED: &str = "import cancelled";

/// A WAV file being written a block at a time at the session rate, in [`LargeImport::dir`].
#[cfg(not(target_arch = "wasm32"))]
struct WavSink {
    path: PathBuf,
    enc: craft_audio::FileEncoder<std::io::BufWriter<super::OpenFile>>,
    rs: soundcraft_dsp::offline::StreamResampler,
}

#[cfg(not(target_arch = "wasm32"))]
impl WavSink {
    /// Creates the file for audio of `channels` at `from` Hz, converted to `rate`.
    fn create(large: &LargeImport, name: &str, from: u32, rate: u32, channels: usize) -> Result<WavSink> {
        if u64::from(rate) > u64::from(from) * u64::from(MAX_RATE_EXPANSION) {
            return Err(EngineError::Io(format!("{name}: {}", RateError::Ratio { from, to: rate }.message(""))));
        }
        let width = u16::try_from(channels).map_err(|_| EngineError::Io(format!("{name}: too many channels")))?;
        if large.owner_only {
            super::make_private_dir(&large.dir)?
        } else {
            super::make_dir(&large.dir)?
        }
        let stem = Path::new(name).file_stem().and_then(OsStr::to_str).unwrap_or(name);
        let (path, f) = new_wav(&large.dir, stem, &large.named)?;
        // 32-bit float, as the engine writes every other imported or in-memory audio: an integer
        // file clamps decoded audio that goes over full scale, which a short import keeps.
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32).with_dither(false);
        match craft_audio::FileEncoder::new(std::io::BufWriter::new(f), &opts, rate, width) {
            Ok(enc) => Ok(WavSink { path, enc, rs: soundcraft_dsp::offline::StreamResampler::new(channels, from, rate) }),
            Err(e) => {
                super::remove_written(&path);
                Err(EngineError::Io(format!("{name}: {e}")))
            }
        }
    }

    /// [`WavSink::push`] for audio of any length, a bounded chunk at a time, so the resampler
    /// never copies (or makes) more than a chunk of it. Stops between chunks once `cancel` is set.
    fn push_chunked(&mut self, audio: &[Vec<f32>], cancel: &std::sync::atomic::AtomicBool) -> std::result::Result<(), String> {
        // (smaller in tests, so a short file spills in several)
        const CHUNK: usize = if cfg!(test) { 1 << 10 } else { 1 << 16 };
        let frames = audio.iter().map(Vec::len).min().unwrap_or(0);
        for at in (0..frames).step_by(CHUNK) {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(CANCELLED.into());
            }
            let end = (at + CHUNK).min(frames);
            let chunk: Vec<Vec<f32>> = audio.iter().map(|c| c[at..end].to_vec()).collect();
            self.push(&chunk)?;
        }
        Ok(())
    }

    fn push(&mut self, block: &[Vec<f32>]) -> std::result::Result<(), String> {
        let out = self.rs.push(block);
        self.write(&out)
    }

    fn write(&mut self, block: &[Vec<f32>]) -> std::result::Result<(), String> {
        let n = block.first().map_or(0, Vec::len);
        if n > 0 {
            self.enc.write(block, n).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Writes the rest and makes the file durable.
    fn finish(mut self) -> std::result::Result<(), String> {
        use std::io::Write;
        let tail = self.rs.finish();
        self.write(&tail)?;
        let mut w = self.enc.finish().map_err(|e| e.to_string())?;
        w.flush().map_err(|e| e.to_string())?;
        w.get_ref().sync_all().map_err(|e| e.to_string())
    }
}

/// Decodes the file at `path` a block at a time for a session at `rate`. While `hold` allows and
/// the audio stays within `limit` it is kept in memory, and the result is what an
/// in-memory decode gives; past that (or from the first block when `hold` is false) everything is
/// converted to `rate` and written to a WAV file in `large.dir`, never holding more than a few
/// blocks, and the audio plays from that file (its path is returned). A failure or a cancel
/// removes the part written.
#[cfg(not(target_arch = "wasm32"))]
fn decode_streaming(
    path: &Path,
    name: &str,
    rate: u32,
    (limit, full): (usize, &str),
    large: &LargeImport,
    hold: bool,
) -> Result<(craft_audio::AudioInfo, Arc<SourceAudio>, Option<PathBuf>)> {
    let io = |e: String| EngineError::Io(format!("{name}: {e}"));
    let file = super::open_read(path)?;
    let ext = path.extension().and_then(OsStr::to_str).map(str::to_ascii_lowercase);
    let mut dec =
        craft_audio::Decoder::open(Arc::new(file), ext.as_deref(), &craft_audio::DecodeOptions::default()).map_err(|e| io(e.to_string()))?;
    let mut info = dec.info().clone();
    let from = info.sample_rate;
    if from == 0 {
        return Err(io("no audio".into()));
    }
    // Planar audio held in memory, as wide as the first block, as a whole-file decode is.
    let mut held: Vec<Vec<f32>> = Vec::new();
    let mut sink: Option<WavSink> = None;
    let (mut width, mut damaged) = (0usize, 0u64);
    let cancelled = || large.cancel.load(std::sync::atomic::Ordering::Relaxed);
    let run = (|| -> Result<()> {
        while let Some(b) = dec.next_block().map_err(|e| io(e.to_string()))? {
            if cancelled() {
                return Err(io(CANCELLED.into()));
            }
            if width == 0 {
                if b.channels.is_empty() {
                    continue;
                }
                width = b.channels.len();
                held = vec![Vec::new(); width];
            }
            // A block with another channel count is concealed as silence, as a whole-file decode does.
            let block = if b.channels.len() == width {
                b.channels
            } else {
                damaged += 1;
                vec![vec![0.0; b.frames()]; width]
            };
            if sink.is_none() {
                let frames = held[0].len() + block.first().map_or(0, Vec::len);
                let fits = hold && frames * width <= limit && holds(frames as f64, width as f64, from, rate, limit);
                if fits && held.iter_mut().zip(&block).all(|(h, b)| h.try_reserve(b.len()).is_ok()) {
                    held.iter_mut().zip(block).for_each(|(h, b)| h.extend(b));
                    continue;
                }
                // Too long to hold: write what is held so far, and the rest after it.
                let mut s = WavSink::create(large, name, from, rate, width)?;
                let so_far = std::mem::take(&mut held);
                let r = s.push_chunked(&so_far, &large.cancel);
                drop(so_far);
                sink = Some(s);
                r.map_err(io)?;
            }
            if let Some(s) = sink.as_mut() {
                s.push(&block).map_err(io)?;
            }
        }
        Ok(())
    })();
    info.damaged += damaged;
    let Some(s) = sink else {
        run?;
        if held.is_empty() {
            return Err(io("no audio".into()));
        }
        info.channels = u16::try_from(held.len()).unwrap_or(u16::MAX);
        info.frames = held.iter().map(Vec::len).min().unwrap_or(0) as u64;
        let buf = at_rate(AudioBuffer { sample_rate: from, channels: held }, rate, limit)
            .map_err(|e| io(e.message(if full.is_empty() { "file is too large to import" } else { full })))?;
        if buf.frames() == 0 {
            return Err(io("no audio".into()));
        }
        return Ok((info, Arc::new(SourceAudio::new(buf)), None));
    };
    let out = s.path.clone();
    // A cancel is checked up to the end: while the last of the file is written, and through the
    // scan that draws its waveform, which reads the whole file again.
    let check = || if cancelled() { Err(io(CANCELLED.into())) } else { Ok(()) };
    let opened = run
        .and_then(|()| check())
        .and_then(|()| s.finish().map_err(io))
        .and_then(|()| match soundcraft_mix::open_streamed_until(&out, rate, 0, &cancelled) {
            Ok(Some(a)) if soundcraft_mix::source_frames(&a) > 0 => Ok(a),
            Ok(Some(_)) => Err(io("no audio".into())),
            Ok(None) => Err(io("the converted file cannot be played from disk".into())),
            Err(_) if cancelled() => Err(io(CANCELLED.into())),
            Err(e) => Err(io(e)),
        })
        .and_then(|a| check().map(|()| a));
    match opened {
        Ok(audio) => Ok((info, audio, Some(out))),
        Err(e) => {
            super::remove_written(&out);
            Err(e)
        }
    }
}

/// Decode and place an audio file. With no target track, a new track of matching width is made.
pub fn import_audio_bytes(e: &mut Engine, name: &str, bytes: &[u8], path: Option<&str>, target: Option<TrackId>, at: Samples) -> Result<Value> {
    let limit = limit_within(remaining_decoded_audio(e.session()), import_limit(), "");
    let (info, audio) = decode_in_memory(name, bytes, e.session().sample_rate.hz(), limit)?;
    let metadata = metadata(&info, e.session().sample_rate.hz());
    place_import(e, name, metadata, audio, path, target, at)
}

/// A file converted for an import, removed unless [`Placed::keep`] is called: the command that
/// places it keeps it once all it does has succeeded, so a failure later in the same command
/// (which puts the session back) leaves no file that nothing plays.
#[must_use]
pub(crate) struct Placed(Option<Arc<Converted>>);

impl Placed {
    pub(crate) fn keep(self) {
        if let Some(file) = self.0 {
            file.placed.store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

/// Place audio from [`decode_import`] (made for this session's rate) as `import_audio_bytes` does.
/// Audio converted to a file ([`LargeImport`]) plays from that file, which is the session's own:
/// its source names it, as a WAV file saving does not have to write again.
pub(crate) fn place_decoded(
    e: &mut Engine,
    name: &str,
    d: DecodedImport,
    path: Option<&str>,
    target: Option<TrackId>,
    at: Samples,
) -> Result<(Value, Placed)> {
    if let Some(link) = d.link {
        let placed = place_import(e, name, d.metadata, d.audio, Some(&link.path), target, at)?;
        if let Some(src) = e.session_mut().sources.last_mut() {
            link.attach(src);
        }
        return Ok((placed, Placed(None)));
    }
    let Some(file) = d.converted else { return Ok((place_import(e, name, d.metadata, d.audio, path, target, at)?, Placed(None))) };
    // On failure `file` is dropped unplaced and removed: nothing plays it.
    // Stored absolute, as a link's path is: a session opened by a relative path keeps that path,
    // and a relative source path means one beside the session file.
    let stored = std::path::absolute(&file.path).unwrap_or_else(|_| file.path.clone());
    let r = place_import(e, name, d.metadata, d.audio, Some(&stored.to_string_lossy()), target, at)?;
    if let Some(src) = r.get("source").and_then(Value::as_u64).and_then(|id| e.session_mut().sources.iter_mut().find(|x| x.id.0 == id)) {
        src.format = FileFormat::Wav;
        src.unsaved = false;
    }
    Ok((r, Placed(Some(file))))
}

/// The format of a new audio track made for a file with `channels` channels.
pub(crate) fn new_track_format(channels: usize) -> ChannelFormat {
    match channels {
        // 7.1.4 is the only 12-channel layout in the registry.
        12 => ChannelFormat::Atmos714,
        _ => ChannelFormat::for_channels(channels),
    }
}

fn place_import(
    e: &mut Engine,
    name: &str,
    metadata: (FileFormat, u64),
    audio: Arc<SourceAudio>,
    path: Option<&str>,
    target: Option<TrackId>,
    at: Samples,
) -> Result<Value> {
    let channels = audio.buffer.channels.len();
    let s = e.session_mut();
    // An explicit non-audio target cannot play the clip: refuse it before registering
    // the source, like `clip.place_source` does.
    if let Some(t) = target
        && !s.track(t).is_some_and(|tr| tr.kind == TrackKind::Audio)
    {
        return Err(EngineError::BadParams("file.import_audio".into(), "audio files go on audio tracks".into()));
    }
    let src = add_source_audio(s, name, audio, path, metadata.0);
    if let Some(sx) = s.sources.last_mut() {
        sx.time_reference = metadata.1;
    }
    let frames = s.source(src).map_or(0, |x| i64::try_from(x.frames).unwrap_or(0));
    let track = match target {
        Some(t) => t,
        None => {
            let stem = Path::new(name).file_stem().and_then(OsStr::to_str).unwrap_or("Audio").to_string();
            let t = s.add_track(TrackKind::Audio, new_track_format(channels), Some(&stem));
            crate::no_input::assign_first_input(s, t)
        }
    };
    let cid = s.new_clip_id();
    let stem = s.source(src).map(|x| x.name.clone()).unwrap_or_default();
    crate::edit::place_clip(s, track, Clip::audio(cid, stem, src, 0, at, frames));
    Ok(json!({"track": track, "clip": cid, "source": src, "frames": frames, "channels": channels}))
}

/// Loads an audio file's bytes into an instrument or MIDI track's Sampler as one undo step ("Load
/// Sampler Sample"): for files that have no path, such as one dropped into the browser. The same
/// checks as `mix.sampler_load`; not journaled, since the bytes can be large.
pub fn load_sampler_bytes(e: &mut Engine, track: TrackId, name: &str, bytes: &[u8]) -> Result<Value> {
    let before = e.session_arc();
    // The step keeps the generations the document had: loading the sample moves its slot's.
    let gens = Arc::clone(&e.state_gens);
    let r = crate::cmd::sampler::attach(e, track, name, bytes, None, Vec::new())?;
    e.push_history("Load Sampler Sample", before, gens);
    Ok(r)
}

/// Resolve each movie referenced by the session file `session` ([`stored_path`]): keep the
/// resolved path when its file exists, else look for a file of the same name next to the session
/// (moved projects) and relink. A movie whose stored path is refused, or resolves to a file that
/// is not there, and has no such copy is marked offline. Returns the movies still missing.
pub fn relink_videos(s: &mut Session, session: &Path) -> Vec<String> {
    relink_videos_saved_to(s, session, None)
}

/// [`relink_videos`], where a full path can also be followed from `origin`, the session file the
/// session is saved to ([`followed_from`](super::session::followed_from)).
pub(crate) fn relink_videos_saved_to(s: &mut Session, session: &Path, origin: Option<&Path>) -> Vec<String> {
    let session_dir = session.parent().unwrap_or(Path::new(""));
    let mut missing = Vec::new();
    for v in &mut s.videos {
        v.offline = None;
        let p = stored_path(&v.path, super::session::followed_from(&v.path, session, origin));
        // The UI opens `path` as it is: keep the checked path, not one relative to the working
        // directory.
        if let Ok(found) = &p
            && file_found(found)
        {
            v.path = found.to_string_lossy().into_owned();
            continue;
        }
        let name = Path::new(&v.path).file_name().map(PathBuf::from).unwrap_or_default();
        let near = [session_dir.join(&name), session_dir.join("Video Files").join(&name)]
            .into_iter()
            .find(|c| !name.as_os_str().is_empty() && file_found(c));
        match (near, p) {
            (Some(c), _) => v.path = c.to_string_lossy().into_owned(),
            // The movie is gone: mark it offline, so the Video track never opens the stored
            // string (which the working directory would resolve). The string itself is kept as
            // stored, so saving does not swap a path relative to the session for this folder's.
            (None, Ok(p)) => {
                missing.push(format!("{} (video)", p.display()));
                v.offline = Some("file not found".into());
            }
            (None, Err(why)) => {
                missing.push(format!("{} (video): {why}", v.path));
                v.offline = Some(why);
            }
        }
    }
    missing
}

#[cfg(test)]
mod rate_tests {
    use super::*;

    #[test]
    fn a_tiny_sample_rate_is_refused_before_it_is_converted() {
        let buf = |rate| AudioBuffer { sample_rate: rate, channels: vec![vec![0.5; 100]; 2] };
        assert!(at_rate(buf(1), 48_000, 1_000_000).is_err());
        let ok = at_rate(buf(8_000), 48_000, 1_000_000).unwrap();
        assert_eq!((ok.sample_rate, ok.frames()), (48_000, 600));
    }

    /// A decoder's buffers grow by doubling: what they hold to spare is given back.
    #[test]
    fn audio_kept_at_its_own_rate_takes_no_spare_memory() {
        let mut ch = Vec::with_capacity(1_000);
        ch.resize(600, 0.5);
        let kept = at_rate(AudioBuffer { sample_rate: 48_000, channels: vec![ch] }, 48_000, 600).unwrap();
        assert!(kept.channels[0].capacity() < 1_000);
    }

    #[test]
    fn an_extreme_rate_expansion_is_refused_whatever_the_sample_budget() {
        let buf = |rate| AudioBuffer { sample_rate: rate, channels: vec![vec![0.5; 100]; 2] };
        // 100 frames at 300 Hz would fit the budget as 128 000 samples, but grow 640-fold.
        assert_eq!(at_rate(buf(300), 192_000, usize::MAX).unwrap_err(), RateError::Ratio { from: 300, to: 192_000 });
        assert!(at_rate(buf(1_500), 192_000, usize::MAX).is_ok(), "128-fold is the supported extreme");
        assert!(at_rate(buf(8_000), 768_000, usize::MAX).is_ok(), "the slowest file at the fastest session");
        // 128.86-fold: integer division would truncate it to 128 and let it through
        assert_eq!(at_rate(buf(1_490), 192_000, usize::MAX).unwrap_err(), RateError::Ratio { from: 1_490, to: 192_000 });
        // a short file that is only over the sample budget is a size refusal, not a rate one
        assert_eq!(at_rate(buf(48_000), 48_000, 10).unwrap_err(), RateError::TooLarge);
        assert!(RateError::Ratio { from: 300, to: 192_000 }.message("big").contains("300 Hz"));
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    /// The decoder has one error for audio past the limit and for memory it can't get.
    #[test]
    fn a_full_computer_is_not_called_a_full_session() {
        assert_eq!(super::size_refusal("960 samples exceeds the 480-sample limit", super::NO_ROOM), super::NO_ROOM);
        let refused = super::size_refusal("cannot allocate decoded audio", super::NO_ROOM);
        assert!(refused.contains("memory this computer has"), "{refused}");
    }

    /// Cancel reaches a spill of held audio, which can be a long write, between its chunks.
    #[test]
    fn a_cancel_stops_a_spill_between_chunks() {
        let dir = std::env::temp_dir().join(format!("sc-spill-cancel-{}", std::process::id()));
        let large = LargeImport { dir: dir.join("Audio Files"), owner_only: false, cancel: Arc::default(), named: Default::default() };
        let mut sink = WavSink::create(&large, "held.flac", 48_000, 48_000, 1).unwrap();
        let held = vec![vec![0.0f32; 10_000]];
        assert!(sink.push_chunked(&held, &large.cancel).is_ok());
        large.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(sink.push_chunked(&held, &large.cancel), Err(CANCELLED.to_string()));
        drop(sink);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
