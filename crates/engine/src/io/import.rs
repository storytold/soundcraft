use super::render::sanitize_name;
use super::{
    Arc, AudioBuffer, ChannelFormat, Clip, Engine, EngineError, FileFormat, OsStr, Path, PathBuf, Result, Samples, Session, Source, SourceAudio,
    SourceId, TrackId, TrackKind, Value, file_found, file_key, json, read_file, stored_path,
};

/// Largest import we accept (samples per channel × channels). On a 64-bit host this is ~4 GiB
/// of f32; a 32-bit process (including wasm32) has far less address space, so its ceiling is
/// ~256 MiB instead.
pub(crate) const MAX_IMPORT_SAMPLES: usize = if cfg!(target_pointer_width = "32") { 1 << 26 } else { 1 << 30 };

/// Upper bound on decoded external audio in one in-memory session pool (frames × channels).
/// Compressed files are refused while decoding once they cross what remains of it, so several
/// tiny files cannot multiply into an unbounded allocation. This is a safety ceiling, not a
/// substitute for streaming long recordings from disk.
pub(crate) const MAX_SESSION_AUDIO_SAMPLES: u64 = MAX_IMPORT_SAMPLES as u64;

/// The decoded sample slots `buf` has allocated, counted as frames × channels rather than bytes.
/// Capacity is what costs memory: decoded vectors can hold spare space beyond their length.
pub(crate) fn buffer_sample_capacity(buf: &AudioBuffer) -> u64 {
    buf.channels.iter().fold(0u64, |total, ch| total.saturating_add(ch.capacity() as u64))
}

/// Decode compressed or PCM audio with a caller-supplied sample ceiling, never more than this
/// platform's per-file maximum. `craft_audio`'s default ceiling is the old per-file maximum;
/// callers decoding hostile files pass what their session can still hold so growth stops before
/// the allocation is made.
pub(crate) fn decode_bounded(bytes: &[u8], ext: Option<&str>, max_samples: u64) -> craft_audio::Result<(craft_audio::AudioInfo, AudioBuffer)> {
    let max_samples = max_samples.min(MAX_IMPORT_SAMPLES as u64);
    craft_audio::decode_with(bytes, ext, &craft_audio::DecodeOptions::default().with_max_samples(max_samples))
}

pub(crate) fn usize_samples(n: u64) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

/// Unique decoded audio allocations already in a session pool. Several source records can share
/// one decoded file; the shared allocation is charged once.
#[derive(Debug, Default)]
pub(crate) struct DecodedAudioUse {
    seen: std::collections::HashSet<usize>,
    samples: u64,
}

impl DecodedAudioUse {
    pub(crate) fn from_session(s: &Session) -> Self {
        let mut use_ = Self::default();
        for id in s.pool.ids() {
            if let Some(audio) = s.pool.get(id) {
                use_.charge_source(audio);
            }
        }
        use_
    }

    pub(crate) fn charge_source(&mut self, audio: &Arc<SourceAudio>) -> u64 {
        if !self.seen.insert(Arc::as_ptr(audio) as usize) {
            return 0;
        }
        let n = buffer_sample_capacity(&audio.buffer);
        self.samples = self.samples.saturating_add(n);
        n
    }

    pub(crate) fn charge_buffer(&mut self, buf: &AudioBuffer) -> u64 {
        let n = buffer_sample_capacity(buf);
        self.samples = self.samples.saturating_add(n);
        n
    }

    pub(crate) fn samples(&self) -> u64 {
        self.samples
    }

    pub(crate) fn remaining(&self, limit: u64) -> u64 {
        limit.saturating_sub(self.samples)
    }
}

/// What remains of the session's decoded-audio budget.
pub fn remaining_decoded_audio_budget(s: &Session) -> u64 {
    DecodedAudioUse::from_session(s).remaining(MAX_SESSION_AUDIO_SAMPLES)
}

fn audio_budget_error() -> EngineError {
    EngineError::Io("too much decoded audio in the session".into())
}

pub(crate) fn ensure_additional_source(s: &Session, audio: &Arc<SourceAudio>, limit: u64) -> Result<()> {
    let mut use_ = DecodedAudioUse::from_session(s);
    use_.charge_source(audio);
    if use_.samples() > limit { Err(audio_budget_error()) } else { Ok(()) }
}

pub(crate) fn ensure_additional_buffer(s: &Session, buf: &AudioBuffer, limit: u64) -> Result<()> {
    let use_ = DecodedAudioUse::from_session(s);
    if buffer_sample_capacity(buf) > use_.remaining(limit) { Err(audio_budget_error()) } else { Ok(()) }
}

/// The most a file's audio may grow when converted to the session rate. Sessions run at 8 kHz to
/// 768 kHz (96×); past this a file is lying about its rate, and converting a few kilobytes would
/// otherwise allocate and filter hundreds of megabytes.
const MAX_RATE_EXPANSION: u32 = 128;

/// Why [`at_rate`] refused a conversion.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RateError {
    /// The input and converted audio together would pass the limit.
    TooLarge,
    /// The file's rate is so far below the session's that converting would grow it past [`MAX_RATE_EXPANSION`].
    Ratio { from: u32, to: u32 },
}

impl RateError {
    /// The refusal as a sentence: `size` says what a size refusal means to the caller.
    pub(crate) fn message(&self, size: &str) -> String {
        match self {
            RateError::TooLarge => size.to_string(),
            RateError::Ratio { from, to } => {
                format!("its {from} Hz sample rate is too low to convert to the session's {to} Hz (at most {MAX_RATE_EXPANSION}-fold)")
            }
        }
    }
}

/// `buf` converted to `rate`, unless converting would grow it more than [`MAX_RATE_EXPANSION`]-
/// fold or the original and converted audio together would pass `limit` samples. Conversion holds
/// both for a time, so the copy is part of what a caller can afford.
pub(crate) fn at_rate(mut buf: AudioBuffer, rate: u32, limit: usize) -> std::result::Result<AudioBuffer, RateError> {
    let from = buf.sample_rate.max(1);
    // widened integers: dividing first would truncate 128.86-fold down to 128
    if u64::from(rate) > u64::from(from) * u64::from(MAX_RATE_EXPANSION) {
        return Err(RateError::Ratio { from, to: rate });
    }
    let converted: u64 = buf.channels.iter().map(|ch| soundcraft_dsp::offline::resampled_len(ch.len(), from, rate) as u64).sum();
    let input = buffer_sample_capacity(&buf);
    let needed = if from == rate { input } else { input.saturating_add(converted) };
    if needed > limit as u64 {
        return Err(RateError::TooLarge);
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
fn add_source_audio(s: &mut Session, name: &str, audio: Arc<SourceAudio>, path: Option<&str>, format: FileFormat) -> SourceId {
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
        frames: audio.frames() as u64,
        sample_rate: s.sample_rate.hz(),
        format,
        time_reference: 0,
        unsaved: true,
    });
    s.pool.insert(id, audio);
    id
}

/// A BWF time stamp (samples at the file's rate) at the session's rate, as the audio is resampled.
fn stamp_at_rate(stamp: u64, file_rate: u32, session_rate: u32) -> u64 {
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
    info: craft_audio::AudioInfo,
    audio: Arc<SourceAudio>,
}

impl DecodedImport {
    /// Frames at the session rate it was decoded for.
    pub fn frames(&self) -> usize {
        self.audio.frames()
    }
}

/// Reads and decodes the audio file at `path` for a session at `rate`, refusing it once it uses
/// more than `max_samples` decoded samples. Thread-safe and slow (the whole file is read,
/// decoded, resampled and given peaks): run it off the UI thread.
pub fn decode_import(path: &str, rate: u32, max_samples: u64) -> Result<DecodedImport> {
    let bytes = read_file(path)?;
    let name = Path::new(path).file_name().and_then(OsStr::to_str).unwrap_or("Audio");
    let (info, audio) = decode_import_bytes_within(name, &bytes, rate, max_samples)?;
    Ok(DecodedImport { key: file_key(Path::new(path)), rate, info, audio })
}

fn decode_import_bytes_within(name: &str, bytes: &[u8], rate: u32, max_samples: u64) -> Result<(craft_audio::AudioInfo, Arc<SourceAudio>)> {
    let ext = Path::new(name).extension().and_then(OsStr::to_str).map(str::to_ascii_lowercase);
    let cap = (MAX_IMPORT_SAMPLES as u64).min(max_samples);
    let (info, buf) = decode_bounded(bytes, ext.as_deref(), cap).map_err(|err| EngineError::Io(format!("{name}: {err}")))?;
    let buf = at_rate(buf, rate, usize_samples(cap)).map_err(|e| EngineError::Io(format!("{name}: {}", e.message("file is too large to import"))))?;
    if buf.frames() == 0 {
        return Err(EngineError::Io(format!("{name}: no audio")));
    }
    Ok((info, Arc::new(SourceAudio::new(buf))))
}

/// Decode and place an audio file. With no target track, a new track of matching width is made.
pub fn import_audio_bytes(e: &mut Engine, name: &str, bytes: &[u8], path: Option<&str>, target: Option<TrackId>, at: Samples) -> Result<Value> {
    import_audio_bytes_within(e, name, bytes, path, target, at, MAX_SESSION_AUDIO_SAMPLES)
}

fn import_audio_bytes_within(
    e: &mut Engine,
    name: &str,
    bytes: &[u8],
    path: Option<&str>,
    target: Option<TrackId>,
    at: Samples,
    session_audio_limit: u64,
) -> Result<Value> {
    let budget = DecodedAudioUse::from_session(e.session()).remaining(session_audio_limit);
    let (info, audio) = decode_import_bytes_within(name, bytes, e.session().sample_rate.hz(), budget)?;
    place_import(e, name, &info, audio, path, target, at)
}

/// Place audio from [`decode_import`] (made for this session's rate) as `import_audio_bytes` does.
pub(crate) fn place_decoded(e: &mut Engine, name: &str, d: DecodedImport, path: Option<&str>, target: Option<TrackId>, at: Samples) -> Result<Value> {
    place_import(e, name, &d.info, d.audio, path, target, at)
}

fn place_import(
    e: &mut Engine,
    name: &str,
    info: &craft_audio::AudioInfo,
    audio: Arc<SourceAudio>,
    path: Option<&str>,
    target: Option<TrackId>,
    at: Samples,
) -> Result<Value> {
    ensure_additional_source(e.session(), &audio, MAX_SESSION_AUDIO_SAMPLES)?;
    let channels = audio.buffer.channels.len();
    let file_rate = info.sample_rate;
    let s = e.session_mut();
    let session_rate = s.sample_rate.hz();
    // An explicit non-audio target cannot play the clip: refuse it before registering
    // the source, like `clip.place_source` does.
    if let Some(t) = target
        && !s.track(t).is_some_and(|tr| tr.kind == TrackKind::Audio)
    {
        return Err(EngineError::BadParams("file.import_audio".into(), "audio files go on audio tracks".into()));
    }
    let src = add_source_audio(s, name, audio, path, FileFormat::of(info));
    if let (Some(bwf), Some(sx)) = (info.bwf.as_ref(), s.sources.last_mut()) {
        sx.time_reference = stamp_at_rate(bwf.time_reference, file_rate, session_rate);
    }
    let frames = s.source(src).map_or(0, |x| i64::try_from(x.frames).unwrap_or(0));
    let track = match target {
        Some(t) => t,
        None => {
            let stem = Path::new(name).file_stem().and_then(OsStr::to_str).unwrap_or("Audio").to_string();
            let t = s.add_track(TrackKind::Audio, ChannelFormat::for_channels(channels), Some(&stem));
            crate::no_input::assign_first_input(s, t)
        }
    };
    let cid = s.new_clip_id();
    let stem = s.source(src).map(|x| x.name.clone()).unwrap_or_default();
    crate::edit::place_clip(s, track, Clip::audio(cid, stem, src, 0, at, frames));
    Ok(json!({"track": track, "clip": cid, "source": src, "frames": frames, "channels": channels}))
}

/// Loads an audio file's bytes into an instrument track's Sampler as one undo step ("Load
/// Sampler Sample"): for files that have no path, such as one dropped into the browser. The same
/// checks as `mix.sampler_load`; not journaled, since the bytes can be large.
pub fn load_sampler_bytes(e: &mut Engine, track: TrackId, name: &str, bytes: &[u8]) -> Result<Value> {
    let before = e.session_arc();
    let r = crate::cmd::sampler::attach(e, track, name, bytes, None, Vec::new())?;
    e.push_undo("Load Sampler Sample", before);
    Ok(r)
}

/// Resolve each movie referenced by the session file `session` ([`stored_path`]): keep the
/// resolved path when its file exists, else look for a file of the same name next to the session
/// (moved projects) and relink. A movie whose stored path is refused, or resolves to a file that
/// is not there, and has no such copy is marked offline. Returns the movies still missing.
pub fn relink_videos(s: &mut Session, session: &Path) -> Vec<String> {
    let session_dir = session.parent().unwrap_or(Path::new(""));
    let mut missing = Vec::new();
    for v in &mut s.videos {
        v.offline = None;
        let p = stored_path(&v.path, session);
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

    #[test]
    fn conversion_counts_the_input_copy_until_conversion_finishes() {
        let frames = 100;
        let buf = || AudioBuffer { sample_rate: 24_000, channels: vec![vec![0.5; frames]] };
        let converted = soundcraft_dsp::offline::resampled_len(frames, 24_000, 48_000);
        let input = buf().channels[0].capacity();
        assert!(at_rate(buf(), 48_000, converted).is_err(), "the output alone fitting is not enough while the input is still held");
        assert!(at_rate(buf(), 48_000, converted + input).is_ok());
    }

    #[test]
    fn allocated_but_unused_input_samples_count_without_a_conversion() {
        let buf = || {
            let mut ch = Vec::with_capacity(20);
            ch.resize(10, 0.5);
            AudioBuffer { sample_rate: 48_000, channels: vec![ch] }
        };
        assert!(at_rate(buf(), 48_000, 19).is_err(), "the allocation is already paid for even though only 10 samples are used");
        assert!(at_rate(buf(), 48_000, 20).is_ok());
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

#[cfg(test)]
mod budget_tests {
    use super::*;

    fn flac(frames: usize, channels: usize) -> Vec<u8> {
        let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; frames]; channels] };
        craft_audio::encode(&buf, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Flac)).unwrap()
    }

    #[test]
    fn decoding_an_import_stops_at_the_caller_budget() {
        let mut bytes = flac(480, 2);
        assert!(bytes.len() < 480 * 2 * 4, "the compressed input is much smaller than its decoded audio");
        assert_eq!(&bytes[..4], b"fLaC");
        assert_eq!(bytes[4] & 0x7f, 0, "the first FLAC metadata block is STREAMINFO");
        bytes[21] &= 0xf0;
        bytes[22..26].fill(0);
        assert!(decode_import_bytes_within("a.flac", &bytes, 48_000, 960).is_ok());
        let err = decode_import_bytes_within("a.flac", &bytes, 48_000, 959).unwrap_err().to_string();
        assert!(err.contains("decode limit"), "{err}");
    }

    #[test]
    fn an_import_over_the_session_budget_is_refused_before_changing_the_session() {
        let mut e = Engine::default();
        let existing = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 100]] };
        add_source(e.session_mut(), "old.wav", existing, None, FileFormat::Wav);
        let wav = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 10]] };
        let bytes = craft_audio::encode(&wav, &craft_audio::EncodeOptions::default()).unwrap();
        let before = serde_json::to_value(e.session()).unwrap();

        let err = import_audio_bytes_within(&mut e, "new.wav", &bytes, None, None, 0, 100).unwrap_err().to_string();
        assert!(err.contains("decode limit") || err.contains("too much decoded audio"), "{err}");
        assert_eq!(serde_json::to_value(e.session()).unwrap(), before);
    }

    #[test]
    fn shared_session_audio_spends_the_import_budget_once() {
        let mut s = Session::default();
        let shared = Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 100]] }));
        let id = SourceId(s.alloc());
        s.pool.insert(id, Arc::clone(&shared));
        assert!(ensure_additional_source(&s, &shared, 100).is_ok(), "the same allocation is already counted");

        let more = Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 1]] }));
        let err = ensure_additional_source(&s, &more, 100).unwrap_err().to_string();
        assert!(err.contains("too much decoded audio"), "{err}");
    }
}
