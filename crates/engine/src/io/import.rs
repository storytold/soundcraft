use super::render::sanitize_name;
#[cfg(not(target_arch = "wasm32"))]
use super::render::{numbered, with_ending};
use super::{
    Arc, AudioBuffer, ChannelFormat, Clip, Engine, EngineError, FileFormat, OsStr, Path, PathBuf, Result, Samples, Session, Source, SourceAudio,
    SourceId, TrackId, TrackKind, Value, file_found, file_key, json, read_file, stored_path,
};
use crate::SrcQuality;
use std::collections::HashSet;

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

/// [`remaining_decoded_audio`] of `s` for audio that could play from disk instead: what a decode that
/// converts no file itself may take, where the file can still be read again and converted.
pub fn remaining_beside_disk(s: &Session) -> u64 {
    room_beside_disk(remaining_decoded_audio(s))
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
    if reason.starts_with("cannot allocate") { NO_MEMORY } else { why }
}

/// Why audio is refused that the computer has no memory left for.
const NO_MEMORY: &str = "too large for the memory this computer has left";

/// `refused`, saying `why` there was nowhere to convert the audio to, when that is known and it is refused for
/// its length or for lack of room or memory, which a file to play it from gets round.
pub(crate) fn why_unconverted(mut refused: EngineError, why: Option<&str>) -> EngineError {
    if let (EngineError::Io(e), Some(why)) = (&mut refused, why)
        && [TOO_LARGE, NO_ROOM, NO_MEMORY].iter().any(|r| e.contains(r))
    {
        e.push_str(&format!(" (nowhere to convert it to: {why})"));
    }
    refused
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
    /// How many more blocks a [`WavSink`] on this thread writes before its disk is full.
    pub(crate) static BLOCKS_UNTIL_FULL: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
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

/// Whether `frames` per channel of `channels` at `from` Hz can be read into memory whole and
/// converted there to `rate`.
pub(crate) fn fits_whole(frames: u64, channels: u16, from: u32, rate: u32) -> bool {
    let limit = import_limit();
    frames.saturating_mul(u64::from(channels)) <= limit as u64 && holds(frames as f64, f64::from(channels), from, rate, limit)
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

/// Why audio too long to hold in memory is refused when there is nowhere to convert it to.
const TOO_LARGE: &str = "file is too large to import";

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

/// `buf` converted to `rate` at `quality`, unless it would then hold more than `limit` samples, be
/// longer than the in-memory conversion gives ([`resample_cap`]: it would be cut short), or grow
/// more than [`MAX_RATE_EXPANSION`]-fold: a file with a tiny sample rate grows by orders of magnitude.
pub(crate) fn at_rate(buf: AudioBuffer, rate: u32, quality: SrcQuality, limit: usize) -> std::result::Result<AudioBuffer, RateError> {
    converted(buf, rate, limit, |ch, from, to| soundcraft_dsp::offline::resample_with(ch, from, to, quality))
}

/// [`at_rate`] for an impulse response, whose direct sound keeps its level when the response opens with it
/// ([`soundcraft_dsp::offline::resample_response`]).
pub(crate) fn response_at_rate(buf: AudioBuffer, rate: u32, limit: usize) -> std::result::Result<AudioBuffer, RateError> {
    converted(buf, rate, limit, soundcraft_dsp::offline::resample_response)
}

fn converted(
    mut buf: AudioBuffer,
    rate: u32,
    limit: usize,
    convert: impl FnOnce(&[Vec<f32>], u32, u32) -> Vec<Vec<f32>>,
) -> std::result::Result<AudioBuffer, RateError> {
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
        buf.channels = convert(&buf.channels, from, rate);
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

/// Register decoded audio as a new source. Resamples to the session rate if needed, at
/// [`SrcQuality::Better`]: the commands that add audio this way (render, split, AudioSuite, the
/// demo) already pass it at the session rate, and imports convert at the engine's quality first.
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

/// The files [`render_to_file`] wrote for the commands running on a thread.
struct Rendered {
    /// How many commands are running, one inside the other.
    running: usize,
    files: Vec<PathBuf>,
}

thread_local! {
    static RENDERED: std::cell::RefCell<Rendered> = const { std::cell::RefCell::new(Rendered { running: 0, files: Vec::new() }) };
}

/// Begins a command, and gives the mark to end it with ([`end_rendered`]).
pub(crate) fn begin_rendered() -> usize {
    RENDERED.with_borrow_mut(|r| {
        r.running += 1;
        r.files.len()
    })
}

/// Ends the command that began at `mark` ([`begin_rendered`]). One that failed, and put the session
/// back, leaves nothing that plays what it rendered: those files are removed. One that worked
/// keeps its files, unless a command it ran inside fails later.
pub(crate) fn end_rendered(mark: usize, failed: bool) {
    let mut files = take_rendered(mark);
    if !failed {
        // The command this one ran in, if any, answers for them now.
        RENDERED.with_borrow_mut(|r| {
            if r.running > 0 {
                r.files.append(&mut files.0);
            }
        });
        files.keep();
    }
}

/// Ends the command that began at `mark`, giving the files it wrote.
pub(crate) fn take_rendered(mark: usize) -> RenderedFiles {
    RenderedFiles(RENDERED.with_borrow_mut(|r| {
        r.running = r.running.saturating_sub(1);
        r.files.split_off(mark.min(r.files.len()))
    }))
}

/// Files rendered for a session that doesn't use them yet: removed when this is dropped, unless
/// they are kept.
#[derive(Debug)]
pub(crate) struct RenderedFiles(Vec<PathBuf>);

impl RenderedFiles {
    /// The session uses them now.
    pub(crate) fn keep(mut self) {
        self.0.clear();
    }
}

impl Drop for RenderedFiles {
    fn drop(&mut self) {
        self.0.iter().for_each(|f| super::remove_written(f));
    }
}

/// Audio a command renders for the session, at the session's rate.
pub(crate) struct Render<'a> {
    pub name: &'a str,
    pub channels: usize,
    pub frames: usize,
    /// Renders it from the start, handing it over a block at a time.
    pub run: &'a dyn Fn(&mut RenderOut) -> Result<()>,
}

impl Render<'_> {
    /// Whether `frames` are all of it, with a `tail` or without.
    fn is_whole(&self, frames: usize, tail: bool) -> bool {
        frames == self.frames || (tail && frames > self.frames)
    }
}

/// Where a render's blocks go: the first frames, as many as the number says, of each channel.
pub(crate) type RenderOut<'a> = dyn FnMut(&[Vec<f32>], usize) -> Result<()> + 'a;

/// What a [`Render`] became, for [`add_rendered`].
pub(crate) enum RenderedAudio {
    /// Played from the file at this path, stored as the session names it.
    #[cfg(not(target_arch = "wasm32"))]
    File(String, Arc<SourceAudio>),
    Memory(AudioBuffer),
}

/// Renders audio for `s`. Audio long enough for a saved session to play from disk is written into
/// the session's `Audio Files` folder as it is made (`folder`, from [`RenderFolder::for_session`])
/// and plays from there, as a long take does, so it is never in memory as a whole. Shorter audio, a
/// session never saved, and audio that can't be written there are kept in memory, for the next save
/// to write. A render that fails leaves no file.
pub(crate) fn render_audio(s: &Session, folder: Option<&RenderFolder>, r: &Render) -> Result<RenderedAudio> {
    render(s, folder, r, false)
}

/// [`render_audio`] of audio that may go on behind its [`Render::frames`]: the tail of a reverb.
pub(crate) fn render_audio_and_tail(s: &Session, folder: Option<&RenderFolder>, r: &Render) -> Result<RenderedAudio> {
    render(s, folder, r, true)
}

fn render(s: &Session, folder: Option<&RenderFolder>, r: &Render, tail: bool) -> Result<RenderedAudio> {
    if let Some(audio) = render_to_file(s, folder, r, tail)? {
        return Ok(audio);
    }
    let channels = collect_blocks(r.channels, r.frames, r.run)?;
    let frames = channels.first().map_or(0, Vec::len);
    if !r.is_whole(frames, tail) || channels.iter().any(|c| c.len() != frames) {
        return Err(wrong_length(r));
    }
    Ok(RenderedAudio::Memory(AudioBuffer { sample_rate: s.sample_rate.hz(), channels }))
}

/// All the audio `run` hands over, in memory.
pub(super) fn collect_blocks(channels: usize, frames: usize, run: impl FnOnce(&mut RenderOut) -> Result<()>) -> Result<Vec<Vec<f32>>> {
    let mut all: Vec<Vec<f32>> = (0..channels).map(|_| Vec::with_capacity(frames)).collect();
    let mut done = 0usize;
    run(&mut |block, n| {
        for (c, b) in all.iter_mut().zip(block) {
            c.extend_from_slice(b.get(..n).unwrap_or(b));
        }
        done = done.saturating_add(n);
        go_on(done, frames)
    })?;
    Ok(all)
}

/// Says that `done` of `all` frames are rendered, and stops the render when it was cancelled.
pub(crate) fn go_on(done: usize, all: usize) -> Result<()> {
    if soundcraft_dsp::follow::at(done, all) { Ok(()) } else { Err(EngineError::Io("cancelled".into())) }
}

/// [`render_audio`] when the result belongs in a file. `None` when it doesn't, or when the file
/// can't be written.
fn render_to_file(s: &Session, folder: Option<&RenderFolder>, r: &Render, tail: bool) -> Result<Option<RenderedAudio>> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(folder) = folder
        && (r.frames as u64).saturating_mul(r.channels as u64) >= super::session::stream_min_samples()
    {
        // A name the session already uses is not taken even when its file is missing: that clip
        // would come back playing this audio.
        let used = file_names(s.sources.iter().map(|src| src.path.as_str()));
        // (most of these documents have the same sources)
        let kept: HashSet<&str> = folder.kept.iter().flat_map(|s| s.sources.iter().map(|src| src.path.as_str())).collect();
        let kept = file_names(kept);
        let taken = |file: &str| {
            let file = file.to_lowercase();
            used.contains(&file) || kept.contains(&file)
        };
        match store_rendered(&folder.files, s.sample_rate.hz(), r, tail, &taken) {
            Ok((path, audio)) => {
                RENDERED.with_borrow_mut(|r| {
                    if r.running > 0 {
                        r.files.push(PathBuf::from(&path));
                    }
                });
                return Ok(Some(RenderedAudio::File(path, audio)));
            }
            Err(NotStored::Render(err)) => return Err(err),
            Err(NotStored::File(err)) => log::warn!("{} stays in memory until the session is saved: {err}", r.name),
        }
    }
    #[cfg(target_arch = "wasm32")]
    // (there are no files there)
    let _ = (s, r, tail, folder.map(|f| (&f.files, &f.kept)));
    Ok(None)
}

/// Where a render of the session goes ([`render_audio`]).
pub(crate) struct RenderFolder {
    files: LargeImport,
    /// The documents that Undo, Redo or opening the saved session again bring back.
    kept: Vec<Arc<Session>>,
}

impl RenderFolder {
    /// The `Audio Files` folder of `e`'s session. None when it was never saved.
    pub(crate) fn for_session(e: &Engine) -> Option<RenderFolder> {
        let files = LargeImport::for_session(e, None)?;
        Some(RenderFolder { files, kept: e.kept_doc_arcs().map(Arc::clone).collect() })
    }
}

/// The file names in `paths`, in lower case.
fn file_names<'a>(paths: impl IntoIterator<Item = &'a str>) -> HashSet<String> {
    paths.into_iter().filter_map(|p| Path::new(p).file_name()?.to_str().map(str::to_lowercase)).collect()
}

fn wrong_length(r: &Render) -> EngineError {
    EngineError::Io(format!("{}: the render did not give all of its audio", r.name))
}

/// Registers rendered audio as a new source of the session ([`render_audio`]).
pub(crate) fn add_rendered(s: &mut Session, name: &str, audio: RenderedAudio) -> SourceId {
    match audio {
        RenderedAudio::Memory(buf) => add_source(s, name, buf, None, FileFormat::Wav),
        #[cfg(not(target_arch = "wasm32"))]
        RenderedAudio::File(path, audio) => {
            let id = add_source_audio(s, name, audio, Some(&path), FileFormat::Wav);
            if let Some(src) = s.sources.last_mut() {
                src.unsaved = false;
            }
            id
        }
    }
}

/// [`render_audio`] and [`add_rendered`] for audio that had to be made in memory as a whole.
pub(crate) fn add_whole(s: &mut Session, folder: Option<&RenderFolder>, name: &str, buf: AudioBuffer) -> SourceId {
    let run = |out: &mut RenderOut| copy_blocks(&buf.channels, out);
    let stored = render_to_file(s, folder, &Render { name, channels: buf.channels.len(), frames: buf.frames(), run: &run }, false);
    let audio = stored.ok().flatten().unwrap_or(RenderedAudio::Memory(buf));
    add_rendered(s, name, audio)
}

/// Why a render is not in a file.
#[cfg(not(target_arch = "wasm32"))]
enum NotStored {
    /// There was no audio to write.
    Render(EngineError),
    /// The file couldn't be written, or not played again.
    File(EngineError),
}

/// Writes `r` to a new file in `folder` as it is rendered, under a name that is not `taken`, and
/// opens it to play from disk. Returns the path a session stores for it. A failure leaves no file.
#[cfg(not(target_arch = "wasm32"))]
fn store_rendered(
    folder: &LargeImport,
    rate: u32,
    r: &Render,
    tail: bool,
    taken: &dyn Fn(&str) -> bool,
) -> std::result::Result<(String, Arc<SourceAudio>), NotStored> {
    let io = |why: String| NotStored::File(EngineError::Io(format!("{}: {why}", r.name)));
    // Stored absolute, as a take's path is (see [`place_decoded`]).
    let dir = std::path::absolute(&folder.dir).map_err(|err| io(err.to_string()))?;
    // Where the automation roots allow writing but not reading, it could not be played again.
    crate::file_access::check_read(&dir).map_err(|err| NotStored::File(EngineError::Io(err)))?;
    // Removes the file however this ends, a panic in the render included, unless it is kept.
    // (declared before the sink, which has the file open and so must be dropped first)
    let mut unfinished = Unfinished(None);
    let mut sink = WavSink::create(&LargeImport { dir, ..folder.clone() }, r.name, rate, rate, SrcQuality::Better, r.channels, taken)
        .map_err(NotStored::File)?;
    let path = sink.path.clone();
    unfinished.0 = Some(path.clone());
    let (mut full, mut frames) = (None, 0usize);
    let rendered = (r.run)(&mut |block, n| {
        frames = frames.saturating_add(n);
        sink.write(block, n).map_err(|why| {
            full = Some(why.clone());
            EngineError::Io(why)
        })?;
        go_on(frames, r.frames)
    });
    if let Some(why) = full {
        return Err(io(why));
    }
    rendered.map_err(NotStored::Render)?;
    if !r.is_whole(frames, tail) {
        return Err(NotStored::Render(wrong_length(r)));
    }
    sink.finish().map_err(io)?;
    let stored = path.to_str().map(str::to_owned).ok_or_else(|| io("its folder's name isn't valid Unicode".into()))?;
    let audio = match soundcraft_mix::open_streamed(&path, rate, 0).map_err(io)? {
        Some(audio) if soundcraft_mix::source_frames(&audio) == frames => audio,
        _ => return Err(io("the file written can't be played from disk".into())),
    };
    unfinished.0 = None;
    // The next save finds the file written already, and syncs only the folders it writes to.
    super::sync_dir(&folder.dir);
    Ok((stored, audio))
}

/// A file not finished yet: removed when this is dropped.
#[cfg(not(target_arch = "wasm32"))]
struct Unfinished(Option<PathBuf>);

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Unfinished {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            super::remove_written(path);
        }
    }
}

/// Hands `audio` to `out` a block at a time.
pub(crate) fn copy_blocks(audio: &[Vec<f32>], out: &mut RenderOut) -> Result<()> {
    let frames = audio.iter().map(Vec::len).min().unwrap_or(0);
    let mut block = vec![Vec::new(); audio.len()];
    for at in (0..frames).step_by(RENDER_BLOCK) {
        let n = RENDER_BLOCK.min(frames - at);
        for (b, c) in block.iter_mut().zip(audio) {
            b.clear();
            b.extend_from_slice(c.get(at..at + n).unwrap_or_default());
        }
        out(&block, n)?;
    }
    Ok(())
}

/// The most frames a render hands over at once (fewer in tests, so a short one takes several).
pub(crate) const RENDER_BLOCK: usize = if cfg!(test) { 1 << 10 } else { 1 << 16 };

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
    /// The file's format, its time stamp at `rate`, and the format of a new track made for it.
    metadata: (FileFormat, u64, ChannelFormat),
    /// The places where the file's audio was lost ([`craft_audio::AudioInfo::damaged`]).
    damaged: u64,
    pub(crate) audio: Arc<SourceAudio>,
    /// The file the session plays from instead of holding its audio: the imported file itself
    /// ([`decode_link`]), or its copy in a Media Folder ([`decode_into`]).
    pub(crate) link: Option<Link>,
    /// The Media Folder its audio is copied to ([`decode_into`]), and the copy, which has no name
    /// there until [`MediaCopy::publish`]. Shared by the import's clones: the first placed takes it
    /// to publish, and dropping the last copy of an import never placed leaves nothing there.
    #[cfg(any(unix, windows))]
    copy: Option<(PathBuf, Arc<std::sync::Mutex<Option<MediaCopy>>>)>,
    /// The file the audio was converted into when it was long but couldn't play from disk as it was
    /// ([`LargeImport`]); the source plays that file from disk. Declared after `audio`, which
    /// holds the file open, so that it is closed before an unplaced file is removed.
    converted: Option<Arc<Converted>>,
    /// The session plays the original until a save copies it ([`decode_in_place`]).
    in_place: Option<InPlace>,
    /// Why audio long enough to play from disk is held in memory after all.
    held: Option<String>,
    /// Why there was nowhere to convert it to ([`DecodedImport::without_a_folder`]).
    pub(crate) no_folder: Option<String>,
}

#[derive(Debug, Clone)]
struct InPlace {
    /// BLAKE3 of the file.
    digest: [u8; 32],
    /// Why it was not copied into the saved session at once.
    warning: Option<String>,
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
    #[cfg(any(unix, windows))]
    pub(super) fn allocated_take(path: &Path) -> Result<Link> {
        crate::file_access::check_read(path).map_err(EngineError::Io)?;
        let full = std::path::absolute(path).map_err(|err| EngineError::Io(err.to_string()))?;
        let digest = super::managed::file_digest(super::open_regular(&full)?)?;
        Ok(Link { path: Self::storable(&full)?.to_owned(), identity: None, digest })
    }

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

    /// Whether its audio fits in [`remaining_beside_disk`] of `s`. Audio that plays from a file takes none of it.
    pub fn fits_beside_disk(&self, s: &Session) -> bool {
        buffer_samples(&self.audio.buffer) <= remaining_beside_disk(s)
    }

    /// Refuses audio that `s` has no room for in memory by now, though it had when this was made.
    pub(crate) fn fit_in(&self, s: &Session) -> Result<()> {
        if self.fits(s) { Ok(()) } else { Err(why_unconverted(EngineError::Io(NO_ROOM.into()), self.no_folder.as_deref())) }
    }

    /// This import, which had no folder to be converted into because of `why`: a session that has no room for it
    /// by the time it is placed says so too.
    pub fn without_a_folder(mut self, why: &str) -> DecodedImport {
        self.no_folder = Some(why.to_owned());
        self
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

    /// Whether it plays the original file, until a save copies that into the session.
    pub fn plays_original(&self) -> bool {
        self.in_place.is_some()
    }

    /// Whether it holds audio in memory that is long enough to play from disk ([`decode_import_into`]
    /// converts such a file).
    pub fn long_in_memory(&self) -> bool {
        soundcraft_mix::streamed(&self.audio).is_none() && !super::in_memory::is_short(&self.audio)
    }

    /// Whether it plays the original although a session, `saved` or not, would have its own copy of a file read in
    /// its turn ([`decode_import_into`]): a saved one of every long file, one never saved of a file too long for memory.
    pub fn lacks_copy(&self, saved: bool) -> bool {
        self.plays_original() && (saved || self.frames().saturating_mul(self.audio.buffer.channels.len()) > import_limit())
    }

    /// Frames at the session rate it was decoded for.
    pub fn frames(&self) -> usize {
        soundcraft_mix::source_frames(&self.audio)
    }
}

/// Where a long import that can't play from disk as it is gets converted to (issue #675): a WAV file
/// in a session's `Audio Files` folder, written a block at a time and then played from disk, as a long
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
        let named = super::named_files(e, &dir);
        Some(LargeImport { dir: dir.join("Audio Files"), owner_only, cancel: Arc::default(), named })
    }
}

/// Reads and decodes the audio file at `path` for a session at `rate`, converting a file at another
/// rate at `quality` (the caller takes [`Engine::src_quality`] when it starts the job). Thread-safe
/// and slow (the whole file is read, decoded, resampled and given peaks): run it off the UI thread.
/// A long file that can be played from disk is not held in memory ([`decode_in_place`]); any other
/// too long to hold is refused, and [`decode_import_into`] converts one instead. `room` is how many
/// samples the session may still hold ([`remaining_decoded_audio`]).
pub fn decode_import(path: &str, rate: u32, quality: SrcQuality, room: u64) -> Result<DecodedImport> {
    decode_import_into(path, rate, quality, room, None)
}

/// [`decode_import`], except that a file whose audio at `rate` is long enough to play from disk, but
/// can't as it is (compressed, or at another rate), is decoded a block at a time into a WAV file in
/// `large`'s folder, and played from there. Short files are decoded into memory exactly as
/// [`decode_import`] does; a file that does not say how long it is is decoded a block at a time
/// into memory until it is that long, and then into the file. Where the file can't be written,
/// audio that fits in memory is held there.
///
/// A long file that can be played from disk is never held in memory, whatever the limit. A saved
/// session gets its copy in `large`'s folder now, so it no longer needs the original (which may be
/// on a card about to be ejected). A session never saved gets a copy there only of a file too long
/// for memory. It plays any other from the original until the first save copies it
/// ([`decode_in_place`]), as a session does when the folder can't be written.
pub fn decode_import_into(path: &str, rate: u32, quality: SrcQuality, room: u64, large: Option<&LargeImport>) -> Result<DecodedImport> {
    let room = if large.is_some() { room_beside_disk(room) } else { room };
    let limit = limit_within(room, import_limit(), "");
    let name = Path::new(path).file_name().and_then(OsStr::to_str).unwrap_or("Audio");
    let key = file_key(Path::new(path));
    let streamed = |hold: usize, large: &LargeImport| -> Result<DecodedImport> {
        let (info, audio, file) = decode_streaming(Path::new(path), name, rate, quality, limit, large, hold)?;
        Ok(DecodedImport {
            key: key.clone(),
            rate,
            metadata: metadata(&info, rate),
            damaged: info.damaged,
            audio,
            link: None,
            #[cfg(any(unix, windows))]
            copy: None,
            converted: file.map(Converted::new),
            in_place: None,
            held: None,
            no_folder: None,
        })
    };
    if plays_from_disk(Path::new(path), rate) {
        let mut warning = None;
        if let Some(large) = large.filter(|l| !l.owner_only || matches!(length_at(Path::new(path), rate, limit.0), Length::TooLong)) {
            match streamed(0, large) {
                Err(e) if !large.cancel.load(std::sync::atomic::Ordering::Relaxed) => {
                    warning = Some(format!(
                        "{name} couldn't be copied into the session, so it plays from the original file until the session is saved: {e}"
                    ));
                }
                done => return done,
            }
        }
        // (a file that can't be read this way is decoded below, which says what is wrong with it)
        let cancelled = || large.is_some_and(|l| l.cancel.load(std::sync::atomic::Ordering::Relaxed));
        match decode_in_place(path, rate, quality, warning, &cancelled) {
            Ok(d) => return Ok(d),
            Err(_) if cancelled() => return Err(EngineError::Io(format!("{name}: {CANCELLED}"))),
            Err(_) => {}
        }
    }
    let mut held = None;
    if let Some(large) = large {
        let length = length_at(Path::new(path), rate, limit.0);
        // Long enough to play from disk, but not as it is (compressed, or at another rate): it plays
        // from the WAV it is converted into. Where that fails, what fits is held in memory instead.
        let hold = match length {
            Length::Long => Some(0),
            Length::Unknown => Some(usize::try_from(super::session::stream_min_samples()).unwrap_or(usize::MAX).min(limit.0)),
            Length::Fits | Length::TooLong => None,
        };
        if let Some(hold) = hold {
            match streamed(hold, large) {
                Err(e) if !large.cancel.load(std::sync::atomic::Ordering::Relaxed) => {
                    held = Some(format!("{name} couldn't be converted to a file to play from disk, so it is held in memory: {e}"));
                }
                done => return done,
            }
        }
        match length {
            Length::TooLong => return streamed(0, large),
            Length::Unknown => return Ok(DecodedImport { held, ..streamed(limit.0, large)? }),
            Length::Fits | Length::Long => {}
        }
    }
    #[cfg(test)]
    WHOLE_READS.with(|n| n.set(n.get() + 1));
    let bytes = read_file(path)?;
    match (decode_in_memory(name, &bytes, rate, quality, limit), large) {
        (Ok((info, audio)), _) => {
            super::in_memory::note(&audio, &info, rate);
            Ok(DecodedImport {
                key,
                rate,
                metadata: metadata(&info, rate),
                damaged: info.damaged,
                audio,
                link: None,
                #[cfg(any(unix, windows))]
                copy: None,
                converted: None,
                in_place: None,
                held,
                no_folder: None,
            })
        }
        // It turned out longer than its header said: convert it after all.
        (Err(Decoded::TooLong(_) | Decoded::NoRoom(_)), Some(large)) => {
            drop(bytes);
            streamed(0, large)
        }
        (Err(e), _) => Err(e.into()),
    }
}

/// Whether the file at `path` is long enough to play from disk in a session at `rate`, and can.
fn plays_from_disk(path: &Path, rate: u32) -> bool {
    frames_on_disk(path, rate).is_some()
}

/// The length of the file at `path`, from its header alone, when a session at `rate` would play it from disk: an
/// import into a saved session copies such a file a block at a time ([`decode_import_into`]).
#[cfg(any(unix, windows))]
pub fn frames_on_disk(path: &Path, rate: u32) -> Option<usize> {
    let file = super::open_read(path).ok()?;
    let ext = path.extension().and_then(OsStr::to_str).map(str::to_ascii_lowercase);
    let dec = craft_audio::Decoder::open(Arc::new(file), ext.as_deref(), &craft_audio::DecodeOptions::default()).ok()?;
    let streams = soundcraft_mix::can_stream(&dec, rate, super::session::stream_min_samples());
    usize::try_from(dec.info().frames).ok().filter(|_| streams)
}

#[cfg(not(any(unix, windows)))]
pub fn frames_on_disk(_: &Path, _: u32) -> Option<usize> {
    None
}

/// An import that plays the file at `path` from where it is until a save copies it into the
/// session. As for a link ([`decode_link`]), each block is checked as it is read: a file changed
/// before that save fails to play or save, and never puts other audio in the session. Refused for
/// a file the session couldn't open again from the path it stores, and once `stop` says to give up.
#[cfg(any(unix, windows))]
fn decode_in_place(path: &str, rate: u32, quality: SrcQuality, warning: Option<String>, stop: &dyn Fn() -> bool) -> Result<DecodedImport> {
    let file = Path::new(path);
    Link::storable(&std::path::absolute(file).map_err(|e| EngineError::Io(format!("{path}: {e}")))?)?;
    let loaded = super::managed::load_until(file, rate, quality, stop)?;
    Ok(DecodedImport {
        key: file_key(file),
        rate,
        metadata: loaded.metadata,
        damaged: loaded.damaged,
        audio: loaded.audio,
        link: None,
        copy: None,
        converted: None,
        in_place: Some(InPlace { digest: loaded.digest, warning }),
        held: None,
        no_folder: None,
    })
}

#[cfg(not(any(unix, windows)))]
fn decode_in_place(path: &str, _: u32, _: SrcQuality, _: Option<String>, _: &dyn Fn() -> bool) -> Result<DecodedImport> {
    Err(EngineError::Io(format!("{path}: not played from disk here")))
}

/// Why an in-memory decode failed.
enum Decoded {
    /// The audio is longer than an import holds in memory.
    TooLong(String),
    /// The session or the computer has no room left for it.
    NoRoom(String),
    Failed(EngineError),
}

impl From<Decoded> for EngineError {
    fn from(d: Decoded) -> EngineError {
        match d {
            Decoded::TooLong(why) | Decoded::NoRoom(why) => EngineError::Io(why),
            Decoded::Failed(e) => e,
        }
    }
}

/// [`decode_import`], with the audio written to one of the Media Folders as a recording with an
/// identity of its own, for the session to play from there. The file at `path` is only read.
#[cfg(any(unix, windows))]
pub fn decode_into(
    path: &str,
    rate: u32,
    quality: SrcQuality,
    room: u64,
    folders: &super::managed::Settings,
    folder: &Path,
) -> Result<DecodedImport> {
    folders.check_destination(folder)?;
    let file = Path::new(path);
    let name = file.file_name().and_then(OsStr::to_str).unwrap_or("Audio");
    // A copy is written whole from memory, so a file too long to hold there is refused up front,
    // before it is read, and the session import (which converts it to disk) is offered instead. One
    // that there is only no room for, in the session or in memory, is refused with that reason.
    let too_long = || EngineError::Io(format!("{name}: too long to copy into a Media Folder; import it into the session instead"));
    let limit = limit_within(room, import_limit(), "");
    let longer_than = |samples| matches!(length_at(file, rate, samples), Length::TooLong);
    if longer_than(limit.0) {
        // (a file too long also for a session holding nothing is not refused for what this one holds)
        let no_room = limit.1 == NO_ROOM && !longer_than(import_limit());
        return Err(if no_room { EngineError::Io(format!("{name}: {NO_ROOM}")) } else { too_long() });
    }
    let bytes = read_file(path)?;
    let (info, audio) = decode_in_memory(name, &bytes, rate, quality, limit).map_err(|d| match d {
        Decoded::TooLong(_) => too_long(),
        Decoded::NoRoom(why) => EngineError::Io(why),
        Decoded::Failed(e) => e,
    })?;
    drop(bytes);
    let (_, time_reference, track_format) = metadata(&info, rate);
    let mut bwf = info.bwf.unwrap_or_default();
    bwf.time_reference = time_reference;
    let wave = craft_media_catalog::ManagedWave::new(file.file_stem().and_then(OsStr::to_str).unwrap_or("Audio"));
    let copy = wave.prepare(folder, &audio.buffer, bwf, Some(info.layout)).map_err(|err| EngineError::Io(err.to_string()))?;
    let link = Link::to_wave(copy.output())?;
    Ok(DecodedImport {
        key: file_key(file),
        rate,
        metadata: (FileFormat::Wav, time_reference, track_format),
        // The copy holds the silence where the file's audio was lost.
        damaged: info.damaged,
        audio,
        link: Some(link),
        copy: Some((folder.to_owned(), Arc::new(std::sync::Mutex::new(Some(copy))))),
        converted: None,
        in_place: None,
        held: None,
        no_folder: None,
    })
}

/// [`decode_import`], for a file the session is to play from where it is. One in a Media Folder
/// with an identity is found again by it.
#[cfg(any(unix, windows))]
pub fn decode_link(path: &str, rate: u32, quality: SrcQuality, room: u64, folders: &super::managed::Settings) -> Result<DecodedImport> {
    let full = std::path::absolute(path).map_err(|err| EngineError::Io(format!("{path}: {err}")))?;
    let stored = full.to_str().ok_or_else(|| EngineError::Io(format!("{path}: its name isn't valid Unicode")))?.to_owned();
    crate::file_access::check_read(&full).map_err(EngineError::Io)?;
    if stored_path(&stored, &full).as_deref() != Ok(full.as_path()) {
        return Err(EngineError::Io(format!("{path}: the session cannot preserve this linked path")));
    }
    let identity = super::managed::identify(&full, folders);
    let want = super::managed::Want { rate, quality, hold: super::Hold { whole: false, room }, overviews: None };
    let loaded = super::managed::load(&full, identity.as_ref(), None, want)?;
    Ok(DecodedImport {
        key: file_key(&full),
        rate,
        metadata: loaded.metadata,
        damaged: loaded.damaged,
        audio: loaded.audio,
        link: Some(Link { path: stored, identity, digest: loaded.digest }),
        #[cfg(any(unix, windows))]
        copy: None,
        converted: None,
        in_place: None,
        held: None,
        no_folder: None,
    })
}

pub(super) fn metadata(info: &craft_audio::AudioInfo, rate: u32) -> (FileFormat, u64, ChannelFormat) {
    let stamp = info.bwf.as_ref().map_or(0, |b| stamp_at_rate(b.time_reference, info.sample_rate, rate));
    (FileFormat::of(info), stamp, file_track_format(info))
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
    /// The soundtrack as an audio import decodes it: in memory, or converted to a file when it is too long for that.
    pub(crate) audio: Result<DecodedImport>,
}

impl PreparedMovie {
    /// Whether the file has neither a readable picture nor audio: importing it fails.
    pub fn is_empty(&self) -> bool {
        self.picture.is_err() && self.audio.is_err()
    }

    /// Whether the soundtrack fits in [`remaining_beside_disk`] of `s`. One converted to a file, or missing, takes none.
    pub fn fits_beside_disk(&self, s: &Session) -> bool {
        self.audio.as_ref().ok().is_none_or(|d| d.fits_beside_disk(s))
    }

    /// This movie, whose soundtrack had nowhere to be converted to because of `why`: when it is left out because it is
    /// too long to hold in memory, or there is no room or memory left for it, its error says so, whether that is
    /// found on reading it or on placing it.
    pub fn without_a_folder(mut self, why: &str) -> PreparedMovie {
        self.audio = match self.audio {
            Ok(d) => Ok(d.without_a_folder(why)),
            Err(e) => Err(why_unconverted(e, Some(why))),
        };
        self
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

/// Reads the movie at `path` and prepares it for a session at `rate` (converting its soundtrack at `quality`).
/// The picture is only described and the soundtrack is read a block at a time, so a movie of any size is never held
/// in memory whole. A soundtrack too long to hold in memory, or that the session has no room for, is converted to a
/// file in `large`'s folder, as [`decode_import_into`] converts an audio file, and refused without one (the movie
/// says why). Thread-safe and slow (the soundtrack is decoded): run it off the UI thread. Fails only when the file
/// cannot be read or the conversion is cancelled. `room` is as for [`decode_import_into`].
pub fn prepare_movie(path: &str, rate: u32, quality: SrcQuality, room: u64, large: Option<&LargeImport>) -> Result<PreparedMovie> {
    // The file's name and stamp are taken before the read, name first: a file that changes while it is read has
    // another stamp when it is placed, and a link pointed at another file meanwhile names another file by then, so
    // what was read is never offered under the name of a file it is not of.
    let key = super::file_key(Path::new(path));
    let stamp = super::movie_stamp(Path::new(path));
    let (picture, audio) = read_movie(path, rate, quality, room, large)?;
    Ok(PreparedMovie { picture: picture.map(|m| m.info().clone()).map_err(|e| e.to_string()), audio, key, rate, stamp })
}

/// A movie's picture, and its soundtrack decoded.
type MovieParts = (soundcraft_video::Result<soundcraft_video::Movie>, Result<DecodedImport>);

#[cfg(not(target_arch = "wasm32"))]
fn read_movie(path: &str, rate: u32, quality: SrcQuality, room: u64, large: Option<&LargeImport>) -> Result<MovieParts> {
    let limit = limit_within(if large.is_some() { room_beside_disk(room) } else { room }, import_limit(), "");
    // One handle for both, so the sound is never of another file than the picture.
    let file = Arc::new(super::open_read(Path::new(path))?);
    let picture = soundcraft_video::Movie::open_source(Arc::clone(&file) as soundcraft_video::SharedSource);
    let name = soundtrack_name(path);
    // A movie without a soundtrack says so. The decoder would read all of it into memory to find that out.
    let decoded = if picture.as_ref().is_ok_and(|m| !m.info().has_audio) {
        Err(EngineError::Io(format!("{name}: no audio")))
    } else {
        decode_blocks(file, &name, rate, quality, limit, large, limit.0)
    };
    let audio = decoded.map(|(info, audio, converted)| DecodedImport {
        key: file_key(Path::new(path)),
        rate,
        metadata: metadata(&info, rate),
        damaged: info.damaged,
        audio,
        link: None,
        #[cfg(any(unix, windows))]
        copy: None,
        converted: converted.map(Converted::new),
        in_place: None,
        held: None,
        no_folder: None,
    });
    // A movie half read is not one without a soundtrack.
    if large.is_some_and(|l| l.cancel.load(std::sync::atomic::Ordering::Relaxed)) {
        return Err(EngineError::Io(format!("{path}: {CANCELLED}")));
    }
    Ok((picture, audio))
}

/// The browser has no file to read in place or to convert to: the movie is read whole.
#[cfg(target_arch = "wasm32")]
fn read_movie(path: &str, rate: u32, quality: SrcQuality, room: u64, _: Option<&LargeImport>) -> Result<MovieParts> {
    let bytes: Arc<[u8]> = read_file(path)?.into();
    let limit = limit_within(room, import_limit(), "");
    let audio = decode_import_bytes(&soundtrack_name(path), &bytes, rate, quality, limit).map(|(info, audio)| DecodedImport {
        key: file_key(Path::new(path)),
        rate,
        metadata: metadata(&info, rate),
        damaged: info.damaged,
        audio,
        link: None,
        converted: None,
        in_place: None,
        held: None,
        no_folder: None,
    });
    Ok((soundcraft_video::Movie::open(bytes), audio))
}

fn decode_import_bytes(
    name: &str,
    bytes: &[u8],
    rate: u32,
    quality: SrcQuality,
    limit: (usize, &str),
) -> Result<(craft_audio::AudioInfo, Arc<SourceAudio>)> {
    let (info, audio) = decode_in_memory(name, bytes, rate, quality, limit)?;
    super::in_memory::note(&audio, &info, rate);
    Ok((info, audio))
}

/// `limit` is from [`limit_within`].
fn decode_in_memory(
    name: &str,
    bytes: &[u8],
    rate: u32,
    quality: SrcQuality,
    (limit, full): (usize, &str),
) -> std::result::Result<(craft_audio::AudioInfo, Arc<SourceAudio>), Decoded> {
    let ext = Path::new(name).extension().and_then(OsStr::to_str).map(str::to_ascii_lowercase);
    let opts = craft_audio::DecodeOptions::default().with_max_samples(limit as u64);
    let (info, buf) = craft_audio::decode_with(bytes, ext.as_deref(), &opts).map_err(|err| match &err {
        craft_audio::AudioError::TooLarge(reason) => match size_refusal(reason, full) {
            // Nothing but its length refuses it: the decoder says how long it may be.
            "" => Decoded::TooLong(format!("{name}: {err}")),
            why => Decoded::NoRoom(format!("{name}: {why}")),
        },
        _ => Decoded::Failed(EngineError::Io(format!("{name}: {err}"))),
    })?;
    let buf = at_rate(buf, rate, quality, limit).map_err(|e| {
        let why = format!("{name}: {}", e.message(if full.is_empty() { TOO_LARGE } else { full }));
        match e {
            RateError::Ratio { .. } => Decoded::Failed(EngineError::Io(why)),
            RateError::TooLarge if full.is_empty() => Decoded::TooLong(why),
            RateError::TooLarge | RateError::Memory => Decoded::NoRoom(why),
        }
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
    /// It fits, and is as long as audio a session plays from disk.
    Long,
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
    _: SrcQuality,
    _: (usize, &str),
    _: &LargeImport,
    _: usize,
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
    if too_long(&dec, rate, limit) {
        return Length::TooLong;
    }
    if !dec.length_known() || bytes as f64 > limit as f64 * 4.0 {
        return Length::Unknown;
    }
    let frames = info.frames as f64 * f64::from(rate) / f64::from(info.sample_rate);
    let channels = f64::from(info.channels.max(1));
    // (a file with more channels than that couldn't play from disk after the conversion either)
    if info.channels <= soundcraft_mix::MAX_STREAM_CHANNELS && frames * channels >= super::session::stream_min_samples() as f64 {
        return Length::Long;
    }
    Length::Fits
}

/// Whether the file says its audio holds more than `limit` samples, or more than fit in memory at `rate`.
#[cfg(not(target_arch = "wasm32"))]
fn too_long(dec: &craft_audio::Decoder<'_>, rate: u32, limit: usize) -> bool {
    let info = dec.info();
    let (frames, channels) = (info.frames as f64, f64::from(info.channels.max(1)));
    // The decoder holds the audio at the file's own rate before it is converted: past the limit
    // there, it can't be decoded into memory whatever its length at the session rate.
    dec.length_known() && (frames * channels > limit as f64 || !holds(frames, channels, info.sample_rate, rate, limit))
}

/// A new file in `dir` named after `stem`, never one that exists already or whose name is `taken`.
#[cfg(not(target_arch = "wasm32"))]
fn new_wav(dir: &Path, stem: &str, taken: &dyn Fn(&str) -> bool) -> Result<(PathBuf, super::OpenFile)> {
    let stem = sanitize_name(stem);
    for n in 1..=10_000u32 {
        let file = with_ending(&stem, &numbered(n, "wav"));
        if taken(&file) {
            continue;
        }
        let path = dir.join(file);
        if let Some(f) = super::create_new_file(&path)? {
            return Ok((path, f));
        }
    }
    Err(EngineError::Io(format!("{}: too many files named {stem}", dir.display())))
}

/// What a cancelled import fails with.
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
    /// Creates the file for audio of `channels` at `from` Hz, converted to `rate` at `quality` ([`new_wav`]).
    fn create(
        large: &LargeImport,
        name: &str,
        from: u32,
        rate: u32,
        quality: SrcQuality,
        channels: usize,
        taken: &dyn Fn(&str) -> bool,
    ) -> Result<WavSink> {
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
        let (path, f) = new_wav(&large.dir, stem, &|file| taken(file) || large.named.contains(&super::fold_case(file)))?;
        // 32-bit float, as the engine writes every other imported or in-memory audio: an integer
        // file clamps decoded audio that goes over full scale, which a short import keeps.
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32).with_dither(false);
        match craft_audio::FileEncoder::new(std::io::BufWriter::new(f), &opts, rate, width) {
            Ok(enc) => Ok(WavSink { path, enc, rs: soundcraft_dsp::offline::StreamResampler::with_quality(channels, from, rate, quality) }),
            Err(e) => {
                super::remove_written(&path);
                Err(EngineError::Io(format!("{name}: {e}")))
            }
        }
    }

    /// [`WavSink::push`] for audio of any length, a bounded chunk at a time, so the resampler
    /// never copies (or makes) more than a chunk of it. Stops between chunks once `cancel` is set.
    fn push_chunked(&mut self, audio: &[Vec<f32>], cancel: &std::sync::atomic::AtomicBool) -> std::result::Result<(), String> {
        const CHUNK: usize = RENDER_BLOCK;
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
        self.write(&out, out.first().map_or(0, Vec::len))
    }

    /// Writes the first `n` frames of `block`, which is at the file's rate.
    fn write(&mut self, block: &[Vec<f32>], n: usize) -> std::result::Result<(), String> {
        #[cfg(test)]
        if let Some(left) = BLOCKS_UNTIL_FULL.get() {
            BLOCKS_UNTIL_FULL.set(Some(left.checked_sub(1).ok_or("no space left on device")?));
        }
        if n > 0 {
            self.enc.write(block, n).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Writes the rest and makes the file durable.
    fn finish(mut self) -> std::result::Result<(), String> {
        use std::io::Write;
        let tail = self.rs.finish();
        self.write(&tail, tail.first().map_or(0, Vec::len))?;
        let mut w = self.enc.finish().map_err(|e| e.to_string())?;
        w.flush().map_err(|e| e.to_string())?;
        craft_atomic::sync_file(w.get_ref()).map_err(|e| e.to_string())
    }
}

/// The file an import reads, at the length it had when it was opened. Once its drive went away its length reads
/// as 0, and the decoders take that for the end of the audio, or for damage that they fill with silence.
#[cfg(not(target_arch = "wasm32"))]
struct AsOpened(Arc<super::OpenFile>, u64);

#[cfg(not(target_arch = "wasm32"))]
impl craft_audio::ByteSource for AsOpened {
    fn len(&self) -> u64 {
        self.1
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
        let was_there = offset.checked_add(buf.len() as u64).is_some_and(|end| end <= self.1);
        self.0.read_at(offset, buf).map_err(|e| {
            if was_there { std::io::Error::other(format!("the file ended early; check that its drive is still connected ({e})")) } else { e }
        })
    }
}

/// [`decode_blocks`] of the file at `path`.
#[cfg(not(target_arch = "wasm32"))]
fn decode_streaming(
    path: &Path,
    name: &str,
    rate: u32,
    quality: SrcQuality,
    limit: (usize, &str),
    large: &LargeImport,
    hold: usize,
) -> Result<(craft_audio::AudioInfo, Arc<SourceAudio>, Option<PathBuf>)> {
    decode_blocks(Arc::new(super::open_read(path)?), name, rate, quality, limit, Some(large), hold)
}

/// Decodes `file`, an audio file called `name`, a block at a time for a session at `rate` (at `quality`).
/// While the audio stays within `hold` samples at `rate` (and within `limit` at its own) it is kept in memory,
/// and the result is what an in-memory decode gives; past that (or from the first block when `hold` is 0) everything is
/// converted to `rate` at `quality` and written to a WAV file in `large.dir`, never holding more than a few
/// blocks, and the audio plays from that file (its path is returned). Without `large` such audio is
/// refused. A failure, a cancel or a file that ends before its length removes the part written.
#[cfg(not(target_arch = "wasm32"))]
fn decode_blocks(
    file: Arc<super::OpenFile>,
    name: &str,
    rate: u32,
    quality: SrcQuality,
    (limit, full): (usize, &str),
    large: Option<&LargeImport>,
    hold: usize,
) -> Result<(craft_audio::AudioInfo, Arc<SourceAudio>, Option<PathBuf>)> {
    let io = |e: String| EngineError::Io(format!("{name}: {e}"));
    let ext = Path::new(name).extension().and_then(OsStr::to_str).map(str::to_ascii_lowercase);
    let len = file.metadata().map_err(|e| io(e.to_string()))?.len();
    let mut dec = craft_audio::Decoder::open(Arc::new(AsOpened(file, len)), ext.as_deref(), &craft_audio::DecodeOptions::default())
        .map_err(|e| io(e.to_string()))?;
    let mut info = dec.info().clone();
    let from = info.sample_rate;
    if from == 0 {
        return Err(io("no audio".into()));
    }
    let hold = if too_long(&dec, rate, limit) { 0 } else { hold };
    let too_large = || io(if full.is_empty() { TOO_LARGE } else { full }.into());
    if hold == 0 && large.is_none() {
        return Err(too_large());
    }
    // Planar audio held in memory, as wide as the first block, as a whole-file decode is.
    let mut held: Vec<Vec<f32>> = Vec::new();
    let mut sink: Option<WavSink> = None;
    let (mut width, mut damaged) = (0usize, 0u64);
    let cancelled = || large.is_some_and(|l| l.cancel.load(std::sync::atomic::Ordering::Relaxed));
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
                let fits = hold > 0 && frames * width <= limit && holds(frames as f64, width as f64, from, rate, hold.min(limit));
                if fits {
                    if held.iter_mut().zip(&block).all(|(h, b)| h.try_reserve(b.len()).is_ok()) {
                        held.iter_mut().zip(block).for_each(|(h, b)| h.extend(b));
                        continue;
                    }
                    // With nowhere to write it, the lack of memory is what refuses it.
                    if large.is_none() {
                        return Err(io(NO_MEMORY.into()));
                    }
                }
                // Too long to hold: write what is held so far, and the rest after it.
                let large = large.ok_or_else(too_large)?;
                let mut s = WavSink::create(large, name, from, rate, quality, width, &|_| false)?;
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
    // What the decoder concealed is only known once it has read the audio, so the info taken
    // before the loop doesn't have it yet; the blocks of another width replaced here add to it.
    info.damaged = dec.info().damaged + damaged;
    let Some(s) = sink else {
        run?;
        if held.is_empty() {
            return Err(io("no audio".into()));
        }
        info.channels = u16::try_from(held.len()).unwrap_or(u16::MAX);
        info.frames = held.iter().map(Vec::len).min().unwrap_or(0) as u64;
        let buf = at_rate(AudioBuffer { sample_rate: from, channels: held }, rate, quality, limit)
            .map_err(|e| io(e.message(if full.is_empty() { TOO_LARGE } else { full })))?;
        if buf.frames() == 0 {
            return Err(io("no audio".into()));
        }
        let audio = Arc::new(SourceAudio::new(buf));
        super::in_memory::note(&audio, &info, rate);
        return Ok((info, audio, None));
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
    let (info, audio) = decode_import_bytes(name, bytes, e.session().sample_rate.hz(), e.src_quality(), limit)?;
    let metadata = metadata(&info, e.session().sample_rate.hz());
    let placed = place_import(e, name, metadata, audio, path, target, at)?;
    Ok(note_damage(e, placed, name, info.damaged))
}

/// The result of an import, with a `warning` when the file's audio has damage: what was lost is
/// silence, or missing from the end, and must not pass for the file's audio (#550). It comes after
/// what else the import could not do, and is a message too, as that is.
fn note_damage(e: &mut Engine, mut placed: Value, name: &str, damaged: u64) -> Value {
    if damaged > 0 {
        let why = format!("{name}: damaged in {damaged} place(s), the lost audio is silent or missing");
        let both = placed["warning"].as_str().map_or_else(|| why.clone(), |first| format!("{first}\n{why}"));
        placed["warning"] = json!(both);
        e.message(why);
    }
    placed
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
    let damaged = d.damaged;
    if let Some(link) = d.link {
        let placed = place_import(e, name, d.metadata, d.audio, Some(&link.path), target, at)?;
        if let Some(src) = e.session_mut().sources.last_mut() {
            link.attach(src);
        }
        return Ok((note_damage(e, placed, name, damaged), Placed(None)));
    }
    if let (Some(original), Some(path)) = (d.in_place, path) {
        // (absolute, as below)
        let stored = std::path::absolute(path).ok().and_then(|p| p.to_str().map(str::to_owned));
        let mut r = place_import(e, name, d.metadata, d.audio, Some(stored.as_deref().unwrap_or(path)), target, at)?;
        if let Some(src) = e.session_mut().sources.last_mut() {
            src.reference.digest = Some(original.digest);
        }
        // One read while the session was saved for the first time started without a folder to copy into.
        let saved_since =
            || format!("{name} plays from the original file until the session is saved again: it was still being read during the last save");
        if let Some(why) = original.warning.or_else(|| e.path.is_some().then(saved_since)) {
            let both = r["warning"].as_str().map_or_else(|| why.clone(), |first| format!("{first}\n{why}"));
            r["warning"] = json!(both);
            e.message(why);
        }
        return Ok((note_damage(e, r, name, damaged), Placed(None)));
    }
    let Some(file) = d.converted else {
        let mut r = place_import(e, name, d.metadata, d.audio, path, target, at)?;
        if let Some(why) = d.held {
            let both = r["warning"].as_str().map_or_else(|| why.clone(), |first| format!("{first}\n{why}"));
            r["warning"] = json!(both);
            e.message(why);
        }
        return Ok((note_damage(e, r, name, damaged), Placed(None)));
    };
    // On failure `file` is dropped unplaced and removed: nothing plays it.
    // Stored absolute, as a link's path is: a session opened by a relative path keeps that path,
    // and a relative source path means one beside the session file.
    let stored = std::path::absolute(&file.path).unwrap_or_else(|_| file.path.clone());
    let r = place_import(e, name, d.metadata, d.audio, Some(&stored.to_string_lossy()), target, at)?;
    if let Some(src) = r.get("source").and_then(Value::as_u64).and_then(|id| e.session_mut().sources.iter_mut().find(|x| x.id.0 == id)) {
        src.format = FileFormat::Wav;
        src.unsaved = false;
    }
    Ok((note_damage(e, r, name, damaged), Placed(Some(file))))
}

/// The format of a new audio track made for a file with `channels` channels. Up to 16 it has as many as the file,
/// so all of them play. Where several formats have that many, it is the one with the widest bed below its heights:
/// a file that names its speakers gets their own ([`file_track_format`]). Past 16 only Ambisonics has as many.
pub(crate) fn new_track_format(channels: usize) -> ChannelFormat {
    match channels {
        9 => ChannelFormat::Atmos702,
        10 => ChannelFormat::Atmos712,
        11 => ChannelFormat::Atmos704,
        12 => ChannelFormat::Atmos714,
        13 => ChannelFormat::Atmos904,
        14 => ChannelFormat::Atmos914,
        15 => ChannelFormat::Atmos906,
        16 => ChannelFormat::Atmos916,
        25 => ChannelFormat::Ambisonics(4),
        36 => ChannelFormat::Ambisonics(5),
        49 => ChannelFormat::Ambisonics(6),
        64 => ChannelFormat::Ambisonics(7),
        _ => ChannelFormat::for_channels(channels),
    }
}

/// The format of a new audio track made for a file: the one with exactly the speakers the file
/// names, so that each channel plays on its own speaker, else the usual one for its channel count.
///
/// Seven channels named as 6.1 can be any seven: Export Clips and Save name a file's speakers from its
/// channel count alone, and a file without names is read the same way.
fn file_track_format(info: &craft_audio::AudioInfo) -> ChannelFormat {
    let channels = usize::from(info.channels);
    let named = info.layout.mask().and_then(|mask| {
        // One pair of surrounds can be named as sides or as backs. The channels are in the same order
        // either way, unless the file has a speaker that comes between the two (0x1C0).
        let mask = if mask & 0x7F0 == 0x600 { mask ^ 0x630 } else { mask };
        ChannelFormat::ALL.into_iter().find(|f| f.channels() == channels && f.channel_mask() == mask)
    });
    named.filter(|f| *f != ChannelFormat::Surround61).unwrap_or_else(|| new_track_format(channels))
}

fn place_import(
    e: &mut Engine,
    name: &str,
    (format, time_reference, track_format): (FileFormat, u64, ChannelFormat),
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
    let src = add_source_audio(s, name, audio, path, format);
    if let Some(sx) = s.sources.last_mut() {
        sx.time_reference = time_reference;
    }
    let frames = s.source(src).map_or(0, |x| i64::try_from(x.frames).unwrap_or(0));
    let mut warning = None;
    let track = match target {
        Some(t) => t,
        None => {
            let stem = Path::new(name).file_stem().and_then(OsStr::to_str).unwrap_or("Audio").to_string();
            // The clip plays the channels that were decoded, whatever the file's header says.
            let format = if track_format.channels() == channels { track_format } else { new_track_format(channels) };
            if format.channels() < channels {
                warning = Some(format!("{name} has {channels} channels, more than a track plays: only the first {} are heard", format.channels()));
            }
            let t = s.add_track(TrackKind::Audio, format, Some(&stem));
            crate::no_input::assign_first_input(s, t)
        }
    };
    let cid = s.new_clip_id();
    let stem = s.source(src).map(|x| x.name.clone()).unwrap_or_default();
    crate::edit::place_clip(s, track, Clip::audio(cid, stem, src, 0, at, frames));
    let mut r = json!({"track": track, "clip": cid, "source": src, "frames": frames, "channels": channels});
    if let Some(why) = warning {
        r["warning"] = json!(why);
        e.message(why);
    }
    Ok(r)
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
/// (moved projects) and relink, if it is the same movie ([`same_movie`]). A movie whose stored path is
/// refused, or resolves to a file that is not there, and has no such copy is marked offline. Returns
/// the movies still missing.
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
        let mut near = [session_dir.join(&name), session_dir.join("Video Files").join(&name)];
        let named = near.iter_mut().filter(|c| !name.as_os_str().is_empty() && file_found(c));
        let mut other = None;
        let mut same = None;
        for c in named {
            if same_movie(v, c) {
                same = Some(std::mem::take(c));
                break;
            }
            other.get_or_insert_with(|| std::mem::take(c));
        }
        let other = other.map(|c: PathBuf| format!("{} doesn't match this movie", c.display()));
        match (same, p) {
            (Some(c), _) => v.path = c.to_string_lossy().into_owned(),
            // The movie is gone: mark it offline, so the Video track never opens the stored
            // string (which the working directory would resolve). The string itself is kept as
            // stored, so saving does not swap a path relative to the session for this folder's.
            (None, Ok(p)) => {
                if let Some(other) = other {
                    let why = format!("file not found, and {other}");
                    missing.push(format!("{} (video): {why}", p.display()));
                    v.offline = Some(why);
                } else {
                    missing.push(format!("{} (video)", p.display()));
                    v.offline = Some("file not found".into());
                }
            }
            (None, Err(why)) => {
                let why = other.map_or_else(|| why.clone(), |other| format!("{why}; {other}"));
                missing.push(format!("{} (video): {why}", v.path));
                v.offline = Some(why);
            }
        }
    }
    missing
}

/// Whether the file at `path` has the picture size, frame rate and length the session keeps of `movie`: another movie
/// can have the same file name. The codec may differ, as in a copy converted for editing. A session that keeps no size
/// or length can't tell, so any file of the name will do.
#[cfg(not(target_arch = "wasm32"))]
fn same_movie(movie: &soundcraft_model::VideoSource, path: &Path) -> bool {
    if movie.width == 0 || movie.height == 0 || movie.frame_rate <= 0.0 || movie.duration <= 0.0 {
        return true;
    }
    let Ok(file) = super::open_read(path) else { return false };
    let Ok(found) = soundcraft_video::Movie::open_source(Arc::new(file)) else { return false };
    same_picture(movie, found.info())
}

#[cfg(not(target_arch = "wasm32"))]
fn same_picture(movie: &soundcraft_model::VideoSource, found: &soundcraft_video::MovieInfo) -> bool {
    let long = |secs: f64| (secs - movie.duration).abs() < 0.5 / movie.frame_rate;
    (found.width, found.height) == (movie.width, movie.height)
        // A file that counts in 1/600 s gives 24 for 23.976, 0.1 % more. The length tells a real 24 from it.
        && (found.frame_rate - movie.frame_rate).abs() < movie.frame_rate * 0.002
        // macOS can hold the last picture of a copy until its sound ends. Counting the pictures leaves that out.
        // A session from an older version keeps the untrimmed length.
        && (long(found.duration) || long(found.untrimmed_duration) || long(found.frame_count as f64 / found.frame_rate))
}

/// The browser has no files beside a session.
#[cfg(target_arch = "wasm32")]
fn same_movie(_: &soundcraft_model::VideoSource, _: &Path) -> bool {
    true
}

#[cfg(test)]
mod movie_tests {
    use super::*;

    /// A converted copy can measure a little differently and is still the same movie. Another cut, or the film at 24
    /// frames a second instead of 23.976, is not.
    #[test]
    fn a_copy_that_measures_a_little_differently_is_the_same_movie() {
        // One minute at 23.976.
        let film = 24_000.0 / 1_001.0;
        let mut found = soundcraft_video::probe(&soundcraft_video::synth::h264_mp4(30, 10).unwrap()).unwrap();
        (found.frame_rate, found.frame_count, found.duration) = (film, 1_440, 1_440.0 / film);
        let movie = soundcraft_model::VideoSource {
            id: SourceId(1),
            name: "picture".into(),
            path: "picture.mov".into(),
            width: found.width,
            height: found.height,
            frame_rate: found.frame_rate,
            duration: found.duration,
            codec: "prores".into(),
            offline: None,
        };
        let with = |frame_rate: f64, frame_count: usize, duration: f64| {
            let mut copy = found.clone();
            (copy.frame_rate, copy.frame_count, copy.duration) = (frame_rate, frame_count, duration);
            same_picture(&movie, &copy)
        };
        assert!(with(film, 1_440, found.duration));
        assert!(with(24.0, 1_440, found.duration), "counted in 1/600 s, the rate reads as 24");
        assert!(with(film, 1_440, found.duration + 2.0 / film), "the last picture is held for two more frames");
        assert!(!with(film, 1_441, 1_441.0 / film), "one frame longer");
        assert!(!with(24.0, 1_440, 60.0), "the same film at 24");
    }

    /// Older versions kept the length with what the movie's edit list leaves out.
    #[test]
    fn a_session_that_keeps_the_untrimmed_length_finds_its_movie() {
        let mut found = soundcraft_video::probe(&soundcraft_video::synth::h264_mp4(30, 10).unwrap()).unwrap();
        // Cut to one second of picture, with a last picture stored two frames too long.
        (found.duration, found.untrimmed_duration) = (1.0, 32.0 / 24.0);
        let kept = |duration: f64| soundcraft_model::VideoSource {
            id: SourceId(1),
            name: "picture".into(),
            path: "picture.mov".into(),
            width: found.width,
            height: found.height,
            frame_rate: found.frame_rate,
            duration,
            codec: found.codec.clone(),
            offline: None,
        };
        assert!(same_picture(&kept(32.0 / 24.0), &found), "saved by an older version");
        assert!(same_picture(&kept(1.0), &found));
        assert!(!same_picture(&kept(27.0 / 24.0), &found), "another cut");
    }
}

#[cfg(test)]
mod rate_tests {
    use super::*;

    #[test]
    fn a_tiny_sample_rate_is_refused_before_it_is_converted() {
        let buf = |rate| AudioBuffer { sample_rate: rate, channels: vec![vec![0.5; 100]; 2] };
        assert!(at_rate(buf(1), 48_000, SrcQuality::Better, 1_000_000).is_err());
        let ok = at_rate(buf(8_000), 48_000, SrcQuality::Better, 1_000_000).unwrap();
        assert_eq!((ok.sample_rate, ok.frames()), (48_000, 600));
    }

    /// A decoder's buffers grow by doubling: what they hold to spare is given back.
    #[test]
    fn audio_kept_at_its_own_rate_takes_no_spare_memory() {
        let mut ch = Vec::with_capacity(1_000);
        ch.resize(600, 0.5);
        let kept = at_rate(AudioBuffer { sample_rate: 48_000, channels: vec![ch] }, 48_000, SrcQuality::Better, 600).unwrap();
        assert!(kept.channels[0].capacity() < 1_000);
    }

    #[test]
    fn an_extreme_rate_expansion_is_refused_whatever_the_sample_budget() {
        let buf = |rate| AudioBuffer { sample_rate: rate, channels: vec![vec![0.5; 100]; 2] };
        // 100 frames at 300 Hz would fit the budget as 128 000 samples, but grow 640-fold.
        assert_eq!(at_rate(buf(300), 192_000, SrcQuality::Better, usize::MAX).unwrap_err(), RateError::Ratio { from: 300, to: 192_000 });
        assert!(at_rate(buf(1_500), 192_000, SrcQuality::Better, usize::MAX).is_ok(), "128-fold is the supported extreme");
        assert!(at_rate(buf(8_000), 768_000, SrcQuality::Better, usize::MAX).is_ok(), "the slowest file at the fastest session");
        // 128.86-fold: integer division would truncate it to 128 and let it through
        assert_eq!(at_rate(buf(1_490), 192_000, SrcQuality::Better, usize::MAX).unwrap_err(), RateError::Ratio { from: 1_490, to: 192_000 });
        // a short file that is only over the sample budget is a size refusal, not a rate one
        assert_eq!(at_rate(buf(48_000), 48_000, SrcQuality::Better, 10).unwrap_err(), RateError::TooLarge);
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
        let mut sink = WavSink::create(&large, "held.flac", 48_000, 48_000, SrcQuality::Better, 1, &|_| false).unwrap();
        let held = vec![vec![0.0f32; 10_000]];
        assert!(sink.push_chunked(&held, &large.cancel).is_ok());
        large.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(sink.push_chunked(&held, &large.cancel), Err(CANCELLED.to_string()));
        drop(sink);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
