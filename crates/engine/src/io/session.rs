use super::bundle::save_session_bundle;
#[cfg(test)]
use super::import::add_source;
use super::import::{MAX_IMPORT_SAMPLES, at_rate, relink_videos};
use super::{
    Arc, Engine, EngineError, OsStr, Path, PathBuf, Result, Session, Source, SourceAudio, file_key, read_file, read_session_text, stored_path,
    write_session,
};

/// Save the session to `path` (a `.scraft` file). Audio that only exists in memory is written
/// as 32-bit float WAV into `Audio Files/` next to it. Returns how many audio files were written.
///
/// In the browser there are no folders: the session and all its audio go out as one bundle file
/// (`<name>.scraftz`, see [`session_bundle`]) through the host's delivery hook ([`set_deliver`]).
pub fn save_session(e: &mut Engine, path: &str) -> Result<usize> {
    if cfg!(target_arch = "wasm32") {
        return save_session_bundle(e, path);
    }
    let (fresh, written, p) = write_session(e.session(), path, false)?;
    let held = e.clipboard.held_sources(e.session());
    // Keep the in-memory document in sync (paths, unsaved flags) without an undo step.
    *e.session_mut() = fresh;
    rebind_streams(e.session_mut(), &p);
    // The session now holds new audio handles for what it played from the old files; the copied
    // sources it held keep being held, so a paste in this session doesn't add them a second time.
    let mut clipboard = std::mem::take(&mut e.clipboard);
    clipboard.rehold(e.session(), &held);
    e.clipboard = clipboard;
    e.path = Some(p.to_string_lossy().into_owned());
    e.mark_clean();
    Ok(written)
}

fn rebind_streams(s: &mut Session, saved: &Path) {
    let rate = s.sample_rate.hz();
    let mut files = DecodedFiles::new();
    for src in s.sources.clone() {
        if linked(&src) {
            continue;
        }
        let Some(st) = s.pool.get(src.id).and_then(|a| soundcraft_mix::streamed(a)) else { continue };
        let Ok(abs) = stored_path(&src.path, saved) else { continue };
        // A save that left the media where it was keeps the take that was opened, even when
        // another program has replaced the file since; Save As plays the copy it wrote.
        if super::same_path(st.path(), &abs) {
            continue;
        }
        if let Ok(audio) = decode_file(&mut files, &abs, rate, false) {
            s.pool.insert(src.id, audio);
        }
    }
}

/// Write a copy of the session (and any audio it needs) without touching the open document —
/// used for autosave / crash recovery. Audio already written for a source is reused.
pub fn save_copy(e: &Engine, path: &str) -> Result<usize> {
    write_session(e.session(), path, true).map(|(_, n, _)| n)
}

/// File › Save Session Copy In: a normal session folder that does not rename, retarget or
/// clean the session that stays open.
pub fn save_session_copy(e: &Engine, path: &str) -> Result<usize> {
    write_session(e.session(), path, false).map(|(_, n, _)| n)
}

/// Open a `.scraft` session and decode its audio files (missing files are reported, not fatal).
pub fn open_session(e: &mut Engine, path: impl AsRef<Path>) -> Result<Vec<String>> {
    let path = path.as_ref();
    open_session_linked(e, path, path)
}

/// [`open_session`], following the media paths in it as if they were stored in the session file
/// `links` (crash recovery: the session written beside the autosave, its paths from the original).
pub(crate) fn open_session_linked(e: &mut Engine, path: &Path, links: &Path) -> Result<Vec<String>> {
    let text = read_session_text(path)?;
    let mut s = Session::from_json(&text).map_err(|err| EngineError::Io(err.to_string()))?;
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut missing = Vec::new();
    let samples: std::collections::HashSet<_> = s.tracks.iter().filter_map(|t| t.instrument.as_ref().and_then(|i| i.sample)).collect();
    let mut reader = SourceReader::new(e, s.sample_rate.hz());
    let mut order: Vec<_> = s.sources.iter_mut().collect();
    order.sort_by_key(|x| !samples.contains(&x.id));
    for src in order {
        match reader.read(src, links, samples.contains(&src.id)) {
            Ok(audio) => s.pool.insert(src.id, audio),
            Err(err) => missing.push(err),
        }
    }
    missing.extend(relink_videos(&mut s, links));
    s.folder = Some(dir);
    e.replace_session(s);
    // Save writes back to `e.path`, which is text: a session at a name that isn't valid Unicode
    // opens as if never saved, rather than saving to a name with replacement characters.
    e.path = path.to_str().map(str::to_owned);
    for m in &missing {
        e.message(format!("missing media: {m}"));
    }
    Ok(missing)
}

/// Decode one source's audio file at the session rate.
pub(super) fn decode_source(bytes: &[u8], ext: Option<&str>, rate: u32) -> std::result::Result<Arc<SourceAudio>, String> {
    let (_, buf) = craft_audio::decode(bytes, ext).map_err(|err| err.to_string())?;
    let buf = at_rate(buf, rate, MAX_IMPORT_SAMPLES).map_err(|e| e.message("too large to load"))?;
    Ok(Arc::new(SourceAudio::new(buf)))
}

/// Whether a session plays `src` from a file outside it, which saving leaves where it is.
pub(crate) fn linked(src: &Source) -> bool {
    src.reference.external || src.media_identity.is_some()
}

/// Reads the audio files a session names.
pub(crate) struct SourceReader {
    rate: u32,
    files: DecodedFiles,
    #[cfg(any(unix, windows))]
    finder: super::managed::Finder,
    /// The verified recordings read so far, by the path and digest saved for them.
    #[cfg(any(unix, windows))]
    recordings: std::collections::HashMap<(String, Option<[u8; 32]>), Vec<(Source, Found)>>,
}

/// Where a source's file is, its audio and, for an identified recording, its digest.
type Found = std::result::Result<(PathBuf, Arc<SourceAudio>, Option<[u8; 32]>), String>;

impl SourceReader {
    /// A reader at `rate`, looking for identified recordings in `e`'s Media Folders.
    pub(crate) fn new(e: &Engine, rate: u32) -> Self {
        let _ = e;
        Self {
            rate,
            files: DecodedFiles::new(),
            #[cfg(any(unix, windows))]
            finder: super::managed::Finder::new(e),
            #[cfg(any(unix, windows))]
            recordings: Default::default(),
        }
    }

    /// The audio of `src`, a source of the session file `links`. For a linked source, notes where
    /// its file is or why it is offline. `whole` is [`decode_file`]'s.
    pub(crate) fn read(&mut self, src: &mut Source, links: &Path, whole: bool) -> std::result::Result<Arc<SourceAudio>, String> {
        let found = self.find(src, links, whole);
        if linked(src) {
            src.reference.location = Some(found.as_ref().map(|(path, ..)| path.clone()).map_err(Clone::clone));
            src.reference.digest = src.reference.digest.or(found.as_ref().ok().and_then(|(_, _, digest)| *digest));
            return found.map(|(_, audio, _)| audio).map_err(|why| format!("{}: {why}", src.name));
        }
        found.map(|(_, audio, _)| audio)
    }

    fn find(&mut self, src: &Source, links: &Path, whole: bool) -> Found {
        let saved = stored_path(&src.path, links).map_err(|why| format!("{}: {why}", src.path));
        #[cfg(any(unix, windows))]
        if src.media_identity.is_some() || (src.reference.external && src.reference.digest.is_some()) {
            let key = (src.path.clone(), src.reference.digest);
            let same = |x: &Source| {
                x.media_identity == src.media_identity && (x.frames, x.channels, x.sample_rate) == (src.frames, src.channels, src.sample_rate)
            };
            if let Some((_, found)) = self.recordings.get(&key).and_then(|r| r.iter().find(|(x, _)| same(x))) {
                return found.clone();
            }
            let found = self.find_recording(src, saved, whole);
            self.recordings.entry(key).or_default().push((src.clone(), found.clone()));
            return found;
        }
        // Legacy external links without either a digest or an ID still open by path.
        let path = saved?;
        let audio = decode_file(&mut self.files, &path, self.rate, whole)?;
        Ok((path, audio, None))
    }

    /// Only an embedded identity allows searching Media Folders after the saved path fails.
    #[cfg(any(unix, windows))]
    fn find_recording(&mut self, src: &Source, saved: std::result::Result<PathBuf, String>, whole: bool) -> Found {
        use super::managed::load_source;
        // A digestless AAF path is only a hint. Import may have refused it
        // because copies disagreed. Never grant it a digest by reopening.
        let unresolved = src.reference.digest.is_none() && matches!(src.media_identity, Some(soundcraft_model::MediaIdentity::Mxf { .. }));
        if unresolved && !self.finder.enabled() {
            return Err("unverified MXF recording: scan Media Folders to resolve it".into());
        }
        let why = match &saved {
            Ok(path) => match if unresolved {
                self.finder.load_candidate(src, path, None, self.rate, whole)
            } else {
                load_source(src, path, self.rate, whole)
            } {
                Ok(loaded) => {
                    if unresolved && let Some(identity) = &src.media_identity {
                        self.finder.agrees(identity, path, loaded.digest).map_err(|err| err.to_string())?;
                    }
                    return Ok((path.clone(), loaded.audio, Some(loaded.digest)));
                }
                Err(err) => err.to_string(),
            },
            Err(why) => why.clone(),
        };
        let Some(identity) = &src.media_identity else { return Err(why) };
        if !self.finder.enabled() {
            return Err(why);
        }
        let (path, digest) = self.finder.find_saved(identity, src.reference.digest, saved.as_deref().ok()).map_err(|err| format!("{why}; {err}"))?;
        let loaded = self.finder.load_candidate(src, &path, Some(digest), self.rate, whole).map_err(|err| format!("{why}; {err}"))?;
        Ok((path, loaded.audio, Some(loaded.digest)))
    }
}

type DecodedFiles = std::collections::HashMap<PathBuf, std::result::Result<Arc<SourceAudio>, String>>;

/// The audio of the file at `p` at `rate`, decoded the first time it is asked for. The error
/// names the file.
/// With `whole` the file is always decoded into memory (a sampler reads its sample directly); a file
/// first asked for that way stays in memory for every source sharing it, so ask for those first.
/// A file named in a session is hostile input too: a path that leaves the read root is not read.
fn decode_file(files: &mut DecodedFiles, p: &Path, rate: u32, whole: bool) -> std::result::Result<Arc<SourceAudio>, String> {
    crate::file_access::check_read(p)?;
    files
        .entry(file_key(p))
        .or_insert_with(|| {
            if !whole && let Ok(Some(audio)) = stream_file(p, rate) {
                return Ok(audio);
            }
            let bytes = read_file(p).map_err(|_| p.display().to_string())?;
            decode_source(&bytes, p.extension().and_then(OsStr::to_str), rate).map_err(|err| format!("{}: {err}", p.display()))
        })
        .clone()
}

pub(crate) const STREAM_MIN_SAMPLES: u64 = 1 << 23;

#[cfg(test)]
thread_local! {
    static TEST_STREAM_MIN: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

pub(super) fn stream_min_samples() -> u64 {
    #[cfg(test)]
    if let Some(n) = TEST_STREAM_MIN.with(std::cell::Cell::get) {
        return n;
    }
    STREAM_MIN_SAMPLES
}

#[cfg(test)]
pub(crate) struct StreamThreshold;

#[cfg(test)]
impl StreamThreshold {
    pub(crate) fn set(samples: u64) -> StreamThreshold {
        TEST_STREAM_MIN.with(|l| l.set(Some(samples)));
        StreamThreshold
    }
}

#[cfg(test)]
impl Drop for StreamThreshold {
    fn drop(&mut self) {
        TEST_STREAM_MIN.with(|l| l.set(None));
    }
}

pub(super) fn stream_file(p: &Path, rate: u32) -> std::result::Result<Option<Arc<SourceAudio>>, String> {
    if cfg!(target_arch = "wasm32") {
        return Ok(None);
    }
    soundcraft_mix::open_streamed(p, rate, stream_min_samples())
}

#[cfg(test)]
mod save_tests {
    use super::super::{AudioBuffer, ChannelFormat, Clip, Engine, FileFormat, Range, TrackKind, back_up, copy_new};
    use super::*;
    use serde_json::json;

    /// A new, empty scratch folder, removed again when the test ends, passed or not.
    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!("soundcraft-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_session_file_too_large_to_parse_is_refused_unread() {
        // #892: a session file is read whole and parsed; past the cap it is refused by its size.
        // The file's length is set, not written, so it takes no time or space to make.
        let dir = Scratch::new("huge-session");
        let path = dir.0.join("Huge.scraft");
        std::fs::File::create(&path).unwrap().set_len(crate::io::MAX_SESSION_BYTES + 1).unwrap();
        let mut e = crate::demo::demo_engine();
        let err = open_session(&mut e, &path).unwrap_err().to_string();
        assert_eq!(err, format!("{} is too large to open (over 256 MiB)", path.display()));
        assert_eq!(e.session().tracks.len(), crate::demo::demo_engine().session().tracks.len());
        let err = e.execute("file.import_session_data", &json!({"path": path.to_string_lossy()})).unwrap_err().to_string();
        assert!(err.contains("too large to open"), "{err}");
    }

    #[test]
    fn a_session_too_large_to_open_is_not_saved_and_leaves_nothing_behind() {
        // #892: what SoundCraft saves, it opens again. A refused save writes no audio and no
        // session; the limit is lowered for this test so a small session reaches it.
        let dir = Scratch::new("refused-save");
        let path = |p: &str| dir.0.join(p).to_string_lossy().into_owned();
        save_session(&mut with_take(0.5), &path("A/Song.scraft")).unwrap();
        let saved = std::fs::metadata(path("A/Song.scraft")).unwrap().len();
        let untouched = |sub: &str| assert!(!dir.0.join(sub).exists(), "{sub} was written");
        {
            let _limit = crate::io::SessionLimit::set(saved - 1);
            let mut e = with_take(0.5);
            let err = save_session(&mut e, &path("B/Song.scraft")).unwrap_err().to_string();
            assert_eq!(err, format!("{} is too large to save: over {} bytes, more than SoundCraft opens", path("B/Song.scraft"), saved - 1));
            assert!(e.is_dirty() && e.path.is_none());
            let err = e.execute("session.save_copy", &json!({"path": path("C/Song.scraft")})).unwrap_err().to_string();
            assert!(err.contains("too large to save"), "{err}");
            for sub in ["B", "C"] {
                untouched(sub);
            }
            // An open refuses the session saved before, now over the limit.
            let err = open_session(&mut Engine::default(), path("A/Song.scraft")).unwrap_err().to_string();
            assert!(err.contains("too large to open"), "{err}");
        }
        {
            // A template holds no audio or clips: a smaller limit refuses it.
            let _limit = crate::io::SessionLimit::set(100);
            std::fs::create_dir_all(dir.0.join("D")).unwrap();
            let err = with_take(0.5).execute("session.save_template", &json!({"path": path("D/Song.scraft")})).unwrap_err().to_string();
            assert!(err.contains("too large to save"), "{err}");
            untouched("D/Song.scraft");
        }
        // Checked before the audio file is named, against the longest name it can get: a
        // session at the limit plus that margin is saved, and is the same size as before.
        let _limit = crate::io::SessionLimit::set(saved + 5);
        save_session(&mut with_take(0.5), &path("B/Song.scraft")).unwrap();
        assert_eq!(std::fs::metadata(path("B/Song.scraft")).unwrap().len(), saved);
        assert_eq!(reopen(&path("B/Song.scraft")).session().sources.len(), 1);
    }

    #[test]
    fn a_saved_session_parses_as_it_did_through_a_tree() {
        // #892: parsing the text directly gives the document the `Value` round trip gave.
        let mut e = crate::demo::demo_engine();
        e.execute("mix.volume", &json!({"track": "Kick", "db": -7.0})).unwrap();
        let text = e.session().to_json().unwrap();
        let mut old: Session = serde_json::from_value(serde_json::from_str(&text).unwrap()).unwrap();
        old.sanitize();
        assert_eq!(Session::from_json(&text).unwrap(), old);
        let mut r = Engine::default();
        let dir = Scratch::new("reparse");
        let path = dir.0.join("Song.scraft").to_string_lossy().into_owned();
        save_session(&mut e, &path).unwrap();
        assert_eq!(open_session(&mut r, &path).unwrap(), Vec::<String>::new());
        assert_eq!(r.session().tracks, e.session().tracks);
    }

    #[test]
    fn autosave_copy_leaves_document_untouched_and_reuses_audio() {
        let mut e = crate::demo::demo_engine();
        e.execute("mix.volume", &serde_json::json!({"track": "Kick", "db": -7.0})).unwrap();
        let dir = std::env::temp_dir().join(format!("soundcraft-autosave-{}", std::process::id()));
        let path = dir.join("Midnight Groove.scraft");
        let p = path.to_string_lossy().into_owned();
        let n1 = save_copy(&e, &p).unwrap();
        let n2 = save_copy(&e, &p).unwrap();
        assert!(n1 >= 5);
        assert_eq!(n2, 0, "second autosave must not rewrite audio");
        assert!(e.is_dirty() && e.path.is_none());
        let mut r = Engine::default();
        open_session(&mut r, &p).unwrap();
        assert_eq!(r.session().track_by_name("Kick").unwrap().mixer.volume_db, -7.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn with_take(level: f32) -> Engine {
        let mut e = Engine::default();
        let s = e.session_mut();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let src = add_source(s, "Audio 1_02", AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 4_800]] }, None, FileFormat::Wav);
        let id = s.new_clip_id();
        crate::edit::place_clip(s, t, Clip::audio(id, "Audio 1_02", src, 0, 0, 4_800));
        e
    }

    fn reopen(path: &str) -> Engine {
        let mut r = Engine::default();
        assert_eq!(open_session(&mut r, path).unwrap(), Vec::<String>::new());
        r
    }

    fn long_takes(dir: &Scratch, tracks: usize, frames: usize) -> String {
        let mut e = Engine::default();
        let s = e.session_mut();
        for k in 0..tracks {
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
            let wave = |c: usize| (0..frames).map(|i| ((i * (k + 3) + c * 7) % 2_001) as f32 / 1_000.0 - 1.0).collect();
            let buf = AudioBuffer { sample_rate: 48_000, channels: vec![wave(0), wave(1)] };
            let src = add_source(s, &format!("Take {k}"), buf, None, FileFormat::Wav);
            let id = s.new_clip_id();
            let mut clip = Clip::audio(id, "Take", src, 300 * k as i64, 1_000 * k as i64, frames as i64 - 5_000);
            clip.fade_in.len = 2_000;
            crate::edit::place_clip(s, t, clip);
        }
        let path = dir.0.join("Long/Long.scraft").to_string_lossy().into_owned();
        save_session(&mut e, &path).unwrap();
        path
    }

    fn sample_bytes(e: &Engine) -> usize {
        let s = e.session();
        s.sources.iter().filter_map(|src| s.pool.get(src.id)).map(|a| a.buffer.channels.iter().map(|c| c.len() * 4).sum::<usize>()).sum()
    }

    #[test]
    fn long_takes_play_from_disk_within_a_memory_bound_and_sound_as_decoded() {
        // #1403: long PCM files at the session rate are not decoded into memory on open.
        let dir = Scratch::new("stream-open");
        let (tracks, frames) = (3, 96 * soundcraft_mix::STREAM_BLOCK);
        let path = long_takes(&dir, tracks, frames);
        let decoded = reopen(&path);
        assert_eq!(sample_bytes(&decoded), tracks * 2 * frames * 4, "below the threshold a file is decoded");
        let _threshold = StreamThreshold::set(1 << 20);
        let mut disk = reopen(&path);
        assert_eq!(sample_bytes(&disk), 0, "the pool holds no samples of a streamed file");
        let range = Range::new(0, frames as i64 + 10_000);
        assert_eq!(soundcraft_mix::render_range(disk.session(), range, 1_024), soundcraft_mix::render_range(decoded.session(), range, 1_024));
        let streams: Vec<_> = disk.session().sources.iter().filter_map(|src| soundcraft_mix::streamed(disk.session().pool.get(src.id)?)).collect();
        assert_eq!(streams.len(), tracks);
        let cache_bound = soundcraft_mix::STREAM_CACHE_BLOCKS * soundcraft_mix::STREAM_BLOCK * 2 * 4;
        let held: usize = streams.iter().map(|st| st.cached_bytes() + st.overview_bytes()).sum();
        let overview: usize = streams.iter().map(|st| st.overview_bytes()).sum();
        assert!(held <= tracks * cache_bound + overview, "{held} bytes held");
        assert!(held * 2 < sample_bytes(&decoded), "{held} bytes held for {} decoded", sample_bytes(&decoded));
        let health = disk.execute("session.audio_health", &json!({})).unwrap();
        assert_eq!(health["healthy"], true, "{health}");
        let copy = dir.0.join("Copy/Long.scraft").to_string_lossy().into_owned();
        save_session_copy(&disk, &copy).unwrap();
        drop(_threshold);
        let copied = reopen(&copy);
        assert_eq!(soundcraft_mix::render_range(copied.session(), range, 1_024), soundcraft_mix::render_range(decoded.session(), range, 1_024));
    }

    #[test]
    fn a_room_tone_is_set_and_filled_from_a_streamed_take() {
        // A streamed take holds no samples in the pool: room tone must measure it by its file.
        let dir = Scratch::new("stream-room-tone");
        let path = long_takes(&dir, 1, 4 * soundcraft_mix::STREAM_BLOCK);
        let _threshold = StreamThreshold::set(1 << 10);
        let mut e = reopen(&path);
        assert_eq!(sample_bytes(&e), 0, "the take plays from disk");
        let (t, clip) = e.session().tracks.iter().find_map(|t| Some((t.id, t.clips().first()?.clone()))).unwrap();
        e.session_mut().edit.selected_tracks = vec![t];
        e.execute("edit.room_tone_set", &json!({"clip": clip.id.0})).unwrap();
        let after = clip.end();
        let r = e.execute("edit.room_tone_fill", &json!({"start": after, "end": after + 48_000})).unwrap();
        assert!(r["clips"].as_u64() > Some(0), "{r}");
    }

    #[test]
    fn a_sampler_sample_stays_in_memory_when_a_stream_eligible_session_reopens() {
        let dir = Scratch::new("stream-sampler");
        let tone: Vec<f32> = (0..48_000).map(|i| 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin()).collect();
        let buf = AudioBuffer { sample_rate: 48_000, channels: vec![tone] };
        let bytes = craft_audio::encode(&buf, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap();
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "instrument", "format": "stereo"})).unwrap();
        let t = e.session().tracks.last().unwrap().id;
        crate::io::load_sampler_bytes(&mut e, t, "tone.wav", &bytes).unwrap();
        let mut seq = soundcraft_midi::Sequence::default();
        seq.notes.push(soundcraft_midi::Note {
            pitch: 60,
            velocity: 127,
            release_velocity: 64,
            channel: 0,
            start: 0,
            length: soundcraft_time::TICKS_PER_QUARTER,
        });
        let s = e.session_mut();
        let cid = s.new_clip_id();
        crate::edit::place_clip(s, t, Clip::midi(cid, "notes", 0, 48_000 * 2, seq));
        let path = dir.0.join("Sampler/Sampler.scraft").to_string_lossy().into_owned();
        save_session(&mut e, &path).unwrap();
        let range = Range::new(0, 48_000);
        let before = soundcraft_mix::render_range(e.session(), range, 512);
        let _threshold = StreamThreshold::set(1 << 12);
        let back = reopen(&path);
        let id = back.session().track(t).unwrap().instrument.as_ref().and_then(|i| i.sample).unwrap();
        let audio = back.session().pool.get(id).unwrap();
        assert!(!audio.buffer.channels.is_empty() && !audio.buffer.channels[0].is_empty(), "the sampler keeps its sample");
        assert!(soundcraft_mix::streamed(audio).is_none());
        let after = soundcraft_mix::render_range(back.session(), range, 512);
        assert!(after[0].iter().fold(0.0f32, |m, v| m.max(v.abs())) > 0.05, "the note sounds");
        assert_eq!(after, before);
    }
    #[test]
    fn an_over_budget_split_of_a_streamed_take_is_refused_before_any_decode() {
        let dir = Scratch::new("stream-split");
        let frames = 96 * soundcraft_mix::STREAM_BLOCK;
        let path = long_takes(&dir, 1, frames);
        let _threshold = StreamThreshold::set(1 << 20);
        let mut e = reopen(&path);
        let src = e.session().sources[0].clone();
        assert!(soundcraft_mix::streamed(e.session().pool.get(src.id).unwrap()).is_some());
        std::fs::remove_dir_all(dir.0.join("Long/Audio Files")).unwrap();
        let (tracks, sources) = (e.session().tracks.len(), e.session().sources.len());
        let _budget = crate::cmd::track::SplitBudget::set(frames);
        let err = e.execute("track.split_into_mono", &json!({"track": e.session().tracks[0].id.0})).unwrap_err().to_string();
        assert!(err.contains("too much audio"), "refused from the metadata, not by a failed read: {err}");
        assert_eq!((e.session().tracks.len(), e.session().sources.len()), (tracks, sources));
    }
    #[test]
    fn a_split_counts_retained_output_with_the_live_decode_of_the_next_take() {
        let dir = Scratch::new("stream-split-peak");
        let frames = 96 * soundcraft_mix::STREAM_BLOCK;
        let path = long_takes(&dir, 2, frames);
        let _threshold = StreamThreshold::set(1 << 20);
        let mut e = reopen(&path);
        let ids: Vec<_> = e.session().tracks.iter().map(|t| t.id.0).collect();
        let (tracks, sources) = (e.session().tracks.len(), e.session().sources.len());
        let _budget = crate::cmd::track::SplitBudget::set(frames * 4);
        for id in &ids {
            e.execute("track.split_into_mono", &json!({"track": id})).expect("one take fits the budget alone");
            e.execute("edit.undo", &json!({})).unwrap();
        }
        let err = e.execute("track.split_into_mono", &json!({"tracks": ids})).unwrap_err().to_string();
        assert!(err.contains("too much audio"), "{err}");
        assert_eq!((e.session().tracks.len(), e.session().sources.len()), (tracks, sources));
    }
    #[test]
    fn a_bounce_fails_when_a_streamed_block_cannot_be_read() {
        let dir = Scratch::new("stream-bounce");
        let frames = 96 * soundcraft_mix::STREAM_BLOCK;
        let path = long_takes(&dir, 1, frames);
        let _threshold = StreamThreshold::set(1 << 20);
        let e = reopen(&path);
        let file = dir.0.join("Long").join(&e.session().sources[0].path);
        std::fs::OpenOptions::new().write(true).open(&file).unwrap().set_len(1 << 16).unwrap();
        let out = dir.0.join("bounce.wav");
        let r = Range::new(0, frames as i64);
        let bounce = crate::io::Bounce::new(e.session_arc(), &out, r, &craft_audio::EncodeOptions::default(), None, false, false).unwrap();
        let err = bounce.run().unwrap_err().to_string();
        assert!(err.contains("could not be read"), "{err}");
    }
    #[test]
    fn a_failed_bounce_stays_failed_when_stepped_again() {
        let dir = Scratch::new("stream-bounce-retry");
        let frames = 96 * soundcraft_mix::STREAM_BLOCK;
        let path = long_takes(&dir, 1, frames);
        let _threshold = StreamThreshold::set(1 << 20);
        let e = reopen(&path);
        let file = dir.0.join("Long").join(&e.session().sources[0].path);
        std::fs::OpenOptions::new().write(true).open(&file).unwrap().set_len(1 << 16).unwrap();
        let out = dir.0.join("bounce.wav");
        // One block at the clip's end, so the failing block is also the last one.
        let end = frames as i64 - 5_000;
        let r = Range::new(end - 1_024, end);
        let mut bounce = crate::io::Bounce::new(e.session_arc(), &out, r, &craft_audio::EncodeOptions::default(), None, false, false).unwrap();
        let err = loop {
            match bounce.step(|| true) {
                Ok(Some(_)) => panic!("the bounce completed without the unreadable block"),
                Ok(None) => {}
                Err(err) => break err,
            }
        };
        assert!(err.to_string().contains("could not be read"), "{err}");
        assert!(bounce.step(|| true).is_err(), "a retry finished the bounce");
        assert!(!out.exists(), "a truncated file was written");
    }

    #[test]
    fn offline_edits_leave_the_session_intact_on_a_stream_read_failure() {
        let dir = Scratch::new("stream-offline-edits");
        let path = long_takes(&dir, 1, 4 * soundcraft_mix::STREAM_BLOCK);
        let end = 4 * soundcraft_mix::STREAM_BLOCK as i64;
        let _threshold = StreamThreshold::set(1 << 10);
        let mut e = reopen(&path);
        let track = &e.session().tracks[0];
        let track_id = track.id.0;
        let clip_id = track.clips()[0].id.0;
        let file = dir.0.join("Long").join(&e.session().sources[0].path);
        std::fs::OpenOptions::new().write(true).open(&file).unwrap().set_len(1 << 16).unwrap();
        let before = e.session_arc();

        for (command, params) in [
            ("clip.gain_render", json!({"clips": [clip_id]})),
            ("audiosuite.process", json!({"process": "duplicate", "clips": [clip_id]})),
            ("track.commit", json!({"tracks": [track_id]})),
            // Unreadable audio must not be scanned as silence or as no transients.
            ("edit.strip_silence", json!({"tracks": [track_id], "start": 0, "end": end})),
            ("edit.separate_at_transients", json!({"tracks": [track_id], "start": 0, "end": end})),
            ("edit.copy_audio_as_midi", json!({"track": track_id, "start": 0, "end": end})),
        ] {
            let err = e.execute(command, &params).unwrap_err();
            assert!(err.to_string().contains("could not be read"), "{command}: {err}");
            assert_eq!(e.session(), &*before, "{command} changed the session on failure");
        }
    }

    #[test]
    fn save_as_moves_a_streamed_take_to_the_saved_copy() {
        let dir = Scratch::new("stream-save-as");
        let frames = 96 * soundcraft_mix::STREAM_BLOCK;
        let path = long_takes(&dir, 1, frames);
        let decoded = reopen(&path);
        let range = Range::new(0, frames as i64);
        let want = soundcraft_mix::render_range(decoded.session(), range, 1_024);
        let _threshold = StreamThreshold::set(1 << 20);
        let mut e = reopen(&path);
        let moved = dir.0.join("Moved/Moved.scraft").to_string_lossy().into_owned();
        save_session(&mut e, &moved).unwrap();
        let st = soundcraft_mix::streamed(e.session().pool.get(e.session().sources[0].id).unwrap()).unwrap();
        assert!(st.path().starts_with(dir.0.join("Moved")), "{}", st.path().display());
        std::fs::remove_dir_all(dir.0.join("Long")).unwrap();
        assert_eq!(soundcraft_mix::render_range(e.session(), range, 1_024), want);
    }

    #[test]
    fn a_paste_after_save_as_still_finds_the_copied_streamed_take_held() {
        let dir = Scratch::new("stream-save-as-paste");
        let frames = 96 * soundcraft_mix::STREAM_BLOCK;
        let path = long_takes(&dir, 1, frames);
        let _threshold = StreamThreshold::set(1 << 20);
        let mut e = reopen(&path);
        let (track, source) = (e.session().tracks[0].id, e.session().sources[0].id);
        e.execute("edit.copy", &json!({"tracks": [track], "start": 0, "end": 10_000})).unwrap();
        let before = e.session().pool.get(source).unwrap().clone();
        let moved = dir.0.join("Moved/Moved.scraft").to_string_lossy().into_owned();
        save_session(&mut e, &moved).unwrap();
        assert!(!Arc::ptr_eq(&before, e.session().pool.get(source).unwrap()), "the save replaced the audio handle");
        let n = e.session().sources.len();
        e.execute("edit.paste", &json!({"tracks": [track], "at": frames as i64 + 48_000})).unwrap();
        let pasted = e.session().track(track).unwrap().clips().iter().map(|c| c.source()).collect::<Vec<_>>();
        assert_eq!(e.session().sources.len(), n, "the paste added a second copy of the take");
        assert!(pasted.iter().all(|s| *s == Some(source)), "{pasted:?}");
    }
    #[cfg(any(unix, windows))]
    #[test]
    fn identified_wave_above_the_stream_channel_limit_decodes_in_memory() {
        use craft_audio::{BwfInfo, BwfUmid, EncodeOptions};
        let dir = Scratch::new("wide");
        let file = dir.0.join("wide.wav");
        let opts = EncodeOptions::default().with_bwf(BwfInfo::default().with_umid(BwfUmid::from_material_uuid([4; 16])));
        let width = usize::from(soundcraft_mix::MAX_STREAM_CHANNELS) + 1;
        let wav = craft_audio::encode(&AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 256]; width] }, &opts).unwrap();
        std::fs::write(&file, wav).unwrap();
        let mut e = Engine::default();
        e.execute("media.configure", &json!({"enabled":true,"folders":[dir.0]})).unwrap();
        let _threshold = StreamThreshold::set(1);
        e.execute("file.import_audio", &json!({"link":true,"path":file})).unwrap();
        let src = &e.session().sources[0];
        assert!(src.media_identity.is_some());
        let audio = e.session().pool.get(src.id).unwrap();
        assert_eq!(audio.buffer.channels.len(), width);
        assert_eq!(audio.frames(), 256);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn undoing_sampler_clear_after_recovery_restores_real_samples() {
        use craft_audio::{BwfInfo, BwfUmid, EncodeOptions};
        let dir = Scratch::new("sampler-undo");
        let file = dir.0.join("take.wav");
        let session = dir.0.join("Mix.scraft");
        let opts = EncodeOptions::default().with_bwf(BwfInfo::default().with_umid(BwfUmid::from_material_uuid([5; 16])));
        let wav = craft_audio::encode(&AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4096]] }, &opts).unwrap();
        std::fs::write(&file, &wav).unwrap();
        let mut e = Engine::default();
        e.execute("media.configure", &json!({"enabled":true,"folders":[dir.0]})).unwrap();
        e.execute("file.import_audio", &json!({"link":true,"path":file})).unwrap();
        let id = e.session().sources[0].id;
        e.execute("track.new", &json!({"kind":"instrument","format":"stereo"})).unwrap();
        let t = e.session().tracks.last().unwrap().id;
        crate::io::load_sampler_bytes(&mut e, t, "tone.wav", &wav).unwrap();
        e.session_mut().track_mut(t).unwrap().instrument.as_mut().unwrap().sample = Some(id);
        e.execute("session.save", &json!({"path":session})).unwrap();
        std::fs::remove_file(&file).unwrap();
        let _threshold = StreamThreshold::set(1);
        e.execute("session.open", &json!({"path":session})).unwrap();
        assert!(!e.session().pool.contains(id));
        e.execute("mix.sampler_clear", &json!({"track":t.0})).unwrap();
        e.execute("session.save", &json!({})).unwrap();
        std::fs::write(dir.0.join("moved.wav"), wav).unwrap();
        e.execute("media.refresh", &json!({})).unwrap();
        assert!(e.undo());
        assert_eq!(e.session().track(t).unwrap().instrument.as_ref().unwrap().sample, Some(id));
        let sample = e.session().pool.get(id).unwrap();
        assert_eq!(sample.frames(), 4096);
        assert!(sample.buffer.channels[0][0] > 0.2);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn identified_pcm_streams_on_link_reopen_and_recovery() {
        use craft_audio::{BwfInfo, BwfUmid, EncodeOptions};
        use craft_media::mxf::{OpAtomPcm, PackageIds, write_opatom_pcm};
        let frames = 4 * soundcraft_mix::STREAM_BLOCK + 51;
        let opts = EncodeOptions::default().with_bwf(BwfInfo::default().with_umid(BwfUmid::from_material_uuid([9; 16])));
        let wav = craft_audio::encode(&AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; frames]] }, &opts).unwrap();
        let ids = PackageIds::from_seed("stream", "Dialogue");
        let opts = OpAtomPcm { sample_rate: 48_000, bits: 24, channels: 1, edit_rate: None, ids, timecode: None };
        let mxf = write_opatom_pcm(&opts, &vec![1_000_000; frames]).unwrap();
        for (name, bytes) in [("voice.wav", wav), ("boom.mxf", mxf)] {
            let dir = Scratch::new(name);
            let file = dir.0.join(name);
            let session = dir.0.join("Mix.scraft");
            let moved = dir.0.join(format!("copy-{name}"));
            std::fs::write(&file, &bytes).unwrap();
            let mut e = Engine::default();
            e.execute("media.configure", &json!({"enabled":true,"folders":[dir.0]})).unwrap();
            let _threshold = StreamThreshold::set(1 << 15);
            let linked = e.execute("file.import_audio", &json!({"link":true,"path":file})).unwrap();
            assert_eq!(linked["imported"][0]["frames"], frames);
            let check = |e: &Engine| {
                let src = &e.session().sources[0];
                assert!(src.media_identity.is_some());
                let audio = e.session().pool.get(src.id).unwrap();
                let disk = soundcraft_mix::streamed(audio).expect("identified take should stream");
                assert_eq!(disk.frames(), frames as u64);
                assert!(disk.decode_span(frames as u64 - 8, 8).unwrap()[0].iter().all(|x| *x > 0.1));
                soundcraft_mix::render_range(e.session(), Range::new(0, 4096), 128)
            };
            let expected = check(&e);
            assert!(expected[0].iter().any(|x| *x > 0.01));
            e.execute("session.save", &json!({"path":session})).unwrap();
            e.execute("session.open", &json!({"path":session})).unwrap();
            assert_eq!(check(&e), expected);
            std::fs::rename(&file, &moved).unwrap();
            e.execute("session.open", &json!({"path":session})).unwrap();
            e.execute("media.refresh", &json!({})).unwrap();
            assert_eq!(check(&e), expected);
            std::fs::write(&file, b"another file").unwrap();
            e.execute("session.save", &json!({})).unwrap();
            assert_eq!(check(&e), expected);
            let disk = soundcraft_mix::streamed(e.session().pool.get(e.session().sources[0].id).unwrap()).unwrap();
            assert_eq!(disk.path(), moved);
            let mut changed = bytes;
            changed[2000] ^= 1;
            std::fs::write(&moved, changed).unwrap();
            assert!(disk.decode_span(0, 100).is_err(), "changed bytes must not play");
        }
    }

    #[test]
    fn a_linked_take_streams_and_stays_where_it_is() {
        let dir = Scratch::new("stream-linked");
        let frames = 96 * soundcraft_mix::STREAM_BLOCK;
        let path = long_takes(&dir, 1, frames);
        let range = Range::new(0, frames as i64);
        let mut e = reopen(&path);
        let want = soundcraft_mix::render_range(e.session(), range, 1_024);
        let file = dir.0.join("Long").join(&e.session().sources[0].path);
        let src = &mut e.session_mut().sources[0];
        (src.path, src.reference.external) = (file.to_string_lossy().into_owned(), true);
        save_session(&mut e, &path).unwrap();

        let _threshold = StreamThreshold::set(1 << 20);
        let stream = |e: &Engine| {
            let src = e.session().sources.last().unwrap();
            soundcraft_mix::streamed(e.session().pool.get(src.id).unwrap()).expect("the take plays from disk").path().to_path_buf()
        };
        let mut e = reopen(&path);
        let moved = dir.0.join("Moved/Moved.scraft").to_string_lossy().into_owned();
        save_session(&mut e, &moved).unwrap();
        for e in [&e, &reopen(&moved)] {
            assert_eq!(stream(e), file, "Save As leaves a linked take where it is");
            assert_eq!(soundcraft_mix::render_range(e.session(), range, 1_024), want);
        }
        assert!(!dir.0.join("Moved/Audio Files").exists());

        let mut other = Engine::default();
        other.execute("file.import_session_data", &json!({"path": moved})).unwrap();
        assert_eq!(stream(&other), file);
        assert_eq!(other.session().sources.last().unwrap().frames, frames as u64);
    }
    #[test]
    fn a_linked_sampler_sample_stays_in_memory_when_a_session_reopens() {
        let dir = Scratch::new("stream-linked-sampler");
        let path = long_takes(&dir, 1, 4 * soundcraft_mix::STREAM_BLOCK);
        let mut e = reopen(&path);
        e.execute("track.new", &json!({"kind": "instrument", "format": "stereo"})).unwrap();
        let t = e.session().tracks.last().unwrap().id;
        let tone = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 48_000]] };
        let bytes = craft_audio::encode(&tone, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap();
        let file = dir.0.join("tone.wav");
        std::fs::write(&file, &bytes).unwrap();
        crate::io::load_sampler_bytes(&mut e, t, "tone.wav", &bytes).unwrap();
        let id = e.session().track(t).unwrap().instrument.as_ref().and_then(|i| i.sample).unwrap();
        let src = e.session_mut().sources.iter_mut().find(|x| x.id == id).unwrap();
        (src.path, src.reference.external, src.unsaved) = (file.to_string_lossy().into_owned(), true, false);
        save_session(&mut e, &path).unwrap();

        let _threshold = StreamThreshold::set(1 << 10);
        let back = reopen(&path);
        let id = back.session().track(t).unwrap().instrument.as_ref().and_then(|i| i.sample).unwrap();
        let sample = back.session().pool.get(id).unwrap();
        assert!(soundcraft_mix::streamed(sample).is_none() && sample.frames() == 48_000, "the sampler reads its sample directly");
    }

    #[test]
    fn an_ordinary_save_keeps_the_streamed_take_that_was_opened() {
        let dir = Scratch::new("stream-save");
        let frames = 96 * soundcraft_mix::STREAM_BLOCK;
        let path = long_takes(&dir, 1, frames);
        let range = Range::new(0, frames as i64);
        let want = soundcraft_mix::render_range(reopen(&path).session(), range, 1_024);
        let _threshold = StreamThreshold::set(1 << 20);
        let mut e = reopen(&path);
        let file = soundcraft_mix::streamed(e.session().pool.get(e.session().sources[0].id).unwrap()).unwrap().path().to_path_buf();
        // Another program writes a new file over the take (a new file renamed into place).
        let silence = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; frames]; 2] };
        let bytes = craft_audio::encode(&silence, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap();
        let tmp = file.with_extension("new");
        std::fs::write(&tmp, bytes).unwrap();
        std::fs::rename(&tmp, &file).unwrap();
        save_session(&mut e, &path).unwrap();
        assert_eq!(soundcraft_mix::render_range(e.session(), range, 1_024), want, "the open take still plays");
    }

    #[test]
    fn saving_never_replaces_audio_of_another_session() {
        let dir = std::env::temp_dir().join(format!("soundcraft-no-replace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = |p: &str| dir.join(p).to_string_lossy().into_owned();
        save_session(&mut with_take(0.5), &path("A/A.scraft")).unwrap();
        save_session(&mut with_take(-0.25), &path("A/A v2.scraft")).unwrap();
        save_session(&mut with_take(0.75), &path("B/B.scraft")).unwrap();
        save_session(&mut reopen(&path("B/B.scraft")), &path("A/B.scraft")).unwrap();
        let levels = ["A/A.scraft", "A/A v2.scraft", "B/B.scraft", "A/B.scraft"].map(|p| {
            let r = reopen(&path(p));
            r.session().pool.get(r.session().sources[0].id).unwrap().buffer.channels[0][0]
        });
        assert_eq!(levels, [0.5, -0.25, 0.75, 0.75]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn consolidating_twice_keeps_both_renders() {
        let dir = std::env::temp_dir().join(format!("soundcraft-consolidate-twice-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Song.scraft").to_string_lossy().into_owned();
        let mut e = crate::demo::demo_engine();
        let kick = e.session().track_by_name("Kick").unwrap().id;
        let end = e.session().content_end();
        let render = |e: &Engine| soundcraft_mix::render_clips(e.session(), kick, Range::new(0, end));
        e.execute("edit.consolidate", &json!({"tracks": [kick.0], "start": 500_000, "end": 560_000})).unwrap();
        save_session(&mut e, &path).unwrap();
        e.execute("edit.consolidate", &json!({"tracks": [kick.0], "start": 1_400_000, "end": 1_500_000})).unwrap();
        save_session(&mut e, &path).unwrap();
        assert!(render(&reopen(&path)) == render(&e));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_after_undo_reuses_the_saved_audio() {
        let dir = std::env::temp_dir().join(format!("soundcraft-undo-resave-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Song.scraft").to_string_lossy().into_owned();
        let mut e = with_take(0.5);
        e.execute("track.new", &json!({})).unwrap();
        assert_eq!(save_session(&mut e, &path).unwrap(), 1);
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(save_session(&mut e, &path).unwrap(), 0);
        assert_eq!(std::fs::read_dir(dir.join("Audio Files")).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_audio_is_trusted_only_in_the_folder_it_was_saved_in() {
        let dir = std::env::temp_dir().join(format!("soundcraft-own-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = |p: &str| dir.join(p).to_string_lossy().into_owned();
        let level = |r: &Engine| r.session().pool.get(r.session().sources[0].id).unwrap().buffer.channels[0][0];
        save_session(&mut with_take(-0.25), &path("B/Other.scraft")).unwrap();
        let mut e = with_take(0.5);
        save_session(&mut e, &path("A/A.scraft")).unwrap();
        e.execute("track.new", &json!({})).unwrap();
        save_session(&mut e, &path("B/B.scraft")).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        e.execute("session.save", &json!({})).unwrap();
        assert_eq!(level(&reopen(&path("B/B.scraft"))), 0.5);
        e.execute("session.save_copy", &json!({"path": path("A/Copy.scraft")})).unwrap();
        e.execute("session.save", &json!({})).unwrap();
        assert_eq!(level(&reopen(&path("B/B.scraft"))), 0.5);
        std::fs::remove_file(dir.join("A/Audio Files/Audio 1_02.wav")).unwrap();
        let mut missing = Engine::default();
        open_session(&mut missing, path("A/A.scraft")).unwrap();
        save_session(&mut missing, &path("B/Moved.scraft")).unwrap();
        let mut r = Engine::default();
        assert_eq!(
            open_session(&mut r, path("B/Moved.scraft")).unwrap(),
            vec![dir.join("A").join("Audio Files").join("Audio 1_02.wav").display().to_string()]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_over_another_session_needs_replace() {
        let dir = std::env::temp_dir().join(format!("soundcraft-replace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Song.scraft").to_string_lossy().into_owned();
        let mut first = with_take(0.5);
        first.execute("session.save_as", &json!({"path": path})).unwrap();
        first.execute("session.save", &json!({})).unwrap();
        first.execute("session.save_as", &json!({"path": dir.join("Song")})).unwrap();
        assert!(first.execute("session.save_template", &json!({"path": path})).is_err());
        let mut second = with_take(-0.25);
        let track = second.session().tracks[0].id.0;
        for id in ["session.save", "session.save_as", "session.save_copy", "session.save_template", "file.export_selected_tracks_as_session"] {
            let err = second.execute(id, &json!({"path": path, "tracks": [track]})).unwrap_err();
            assert!(err.to_string().contains("`replace: true`"), "{id}: {err}");
        }
        assert_eq!(std::fs::read_dir(dir.join("Audio Files")).unwrap().count(), 1);
        Engine::default().execute("session.save_as", &json!({"path": dir.join("New/New.scraft")})).unwrap();
        std::fs::copy(&path, dir.join("Song")).unwrap();
        let mut bare = Engine::default();
        open_session(&mut bare, dir.join("Song")).unwrap();
        bare.execute("session.save", &json!({})).unwrap();
        second.execute("session.save_as", &json!({"path": path, "replace": true})).unwrap();
        let r = reopen(&path);
        assert_eq!(r.session().pool.get(r.session().sources[0].id).unwrap().buffer.channels[0][0], -0.25);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_keeps_the_last_ten_versions_as_backups() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Song.scraft");
        let mut e = Engine::default();
        let mut versions = Vec::new();
        for i in 0..12 {
            e.execute("track.new", &json!({"name": format!("T{i}")})).unwrap();
            save_session(&mut e, &path.to_string_lossy()).unwrap();
            save_session(&mut e, &path.to_string_lossy()).unwrap();
            versions.push(std::fs::read(&path).unwrap());
        }
        let backup = |n: usize| std::fs::read(dir.join(format!("Backups/Song backup {n}.scraft"))).ok();
        assert_eq!(std::fs::read_dir(dir.join("Backups")).unwrap().count(), 10);
        assert_eq!((backup(1), backup(2), backup(11)), (None, Some(versions[1].clone()), Some(versions[10].clone())));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_never_overwrites_an_existing_entry_when_numbers_run_out() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-full-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Backups")).unwrap();
        let path = dir.join("Song.scraft");
        std::fs::write(&path, b"session").unwrap();
        let last = dir.join(format!("Backups/Song backup {}.scraft", u32::MAX));
        std::fs::write(&last, b"sentinel").unwrap();
        back_up(&path);
        assert_eq!(std::fs::read(&last).unwrap(), b"sentinel");
        let dest = dir.join("Backups/Song backup 1.scraft");
        std::fs::write(&dest, b"taken").unwrap();
        assert!(copy_new(&path, &dest).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"taken");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn backup_never_writes_through_a_link_to_an_outside_file() {
        let dir = std::env::temp_dir().join(format!("soundcraft-backups-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Project/Backups")).unwrap();
        let outside = dir.join("outside.txt");
        std::fs::write(&outside, b"sentinel").unwrap();
        let path = dir.join("Project/Song.scraft");
        std::fs::write(&path, b"session").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join(format!("Project/Backups/Song backup {}.scraft", u32::MAX))).unwrap();
        back_up(&path);
        let link = dir.join("Project/Backups/Song backup 1.scraft");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        assert!(copy_new(&path, &link).is_err());
        assert_eq!(std::fs::read(&outside).unwrap(), b"sentinel");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_gives_sources_that_share_a_path_their_own_files() {
        let mut s = Session::default();
        let loud = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 64]] };
        let quiet = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 64]] };
        add_source(&mut s, "tone", loud, Some("Audio Files/tone.wav"), FileFormat::Wav);
        add_source(&mut s, "tone", quiet, Some("Audio Files/tone.wav"), FileFormat::Wav);
        let mut e = Engine::new(s);
        let dir = std::env::temp_dir().join(format!("soundcraft-shared-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Shared.scraft");
        save_session(&mut e, &path.to_string_lossy()).unwrap();
        let paths: Vec<_> = e.session().sources.iter().map(|src| src.path.clone()).collect();
        assert_eq!(paths.len(), 2);
        assert_ne!(paths[0], paths[1], "{paths:?}");
        let a = std::fs::read(dir.join(&paths[0])).unwrap();
        let b = std::fs::read(dir.join(&paths[1])).unwrap();
        assert_ne!(a, b);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod open_tests {
    use super::super::{AudioBuffer, ChannelFormat, Clip, EncodeOptions, Engine, FileFormat, SourceId, TrackKind};
    use super::*;
    use serde_json::json;

    #[test]
    fn a_file_named_by_many_sources_is_decoded_once() {
        let dir = std::env::temp_dir().join(format!("soundcraft-shared-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 480]] };
        std::fs::write(dir.join("k.wav"), craft_audio::encode(&audio, &EncodeOptions::default()).unwrap()).unwrap();
        let mut s = Session::default();
        for _ in 0..3 {
            add_source(&mut s, "k", audio.clone(), Some("k.wav"), FileFormat::Wav);
        }
        let path = dir.join("Song.scraft").to_string_lossy().into_owned();
        std::fs::write(&path, s.to_json().unwrap()).unwrap();
        let mut e = Engine::default();
        assert!(open_session(&mut e, &path).unwrap().is_empty());
        let (sources, pool) = (&e.session().sources, &e.session().pool);
        let first = pool.get(sources[0].id).unwrap();
        assert!(sources.iter().all(|src| pool.get(src.id).is_some_and(|a| Arc::ptr_eq(a, first))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sources_playing_one_file_share_it_when_saved() {
        let dir = std::env::temp_dir().join(format!("soundcraft-shared-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Audio Files")).unwrap();
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 480]] };
        std::fs::write(dir.join("Audio Files/k.wav"), craft_audio::encode(&audio, &EncodeOptions::default()).unwrap()).unwrap();
        let mut s = Session::default();
        for _ in 0..3 {
            add_source(&mut s, "k", audio.clone(), Some("Audio Files/k.wav"), FileFormat::Wav);
        }
        s.sources.iter_mut().for_each(|src| src.unsaved = false);
        let path = dir.join("Song.scraft").to_string_lossy().into_owned();
        std::fs::write(&path, s.to_json().unwrap()).unwrap();
        let mut e = Engine::default();
        open_session(&mut e, &path).unwrap();
        assert_eq!(save_session(&mut e, &path).unwrap(), 0);
        assert!(e.session().sources.iter().all(|src| src.path == "Audio Files/k.wav"));
        assert_eq!(save_copy(&e, &dir.join("copy/Song.scraft").to_string_lossy()).unwrap(), 1);
        assert_eq!(std::fs::read_dir(dir.join("copy/Audio Files")).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn stored_paths_are_taken_from_the_session_folder() {
        let session = std::env::temp_dir().join("s").join("Song.scraft");
        assert_eq!(stored_path("Audio Files/k.wav", &session), Ok(session.with_file_name("Audio Files").join("k.wav")));
        #[cfg(windows)]
        assert_eq!(stored_path("Audio Files/take:2.wav", &session), Err("not opened: the path is not valid".into()));
        #[cfg(not(windows))]
        assert_eq!(stored_path(r"C:\Audio\k.wav", &session), Err("not opened: the path is not valid".into()));
    }

    #[test]
    fn stored_media_paths_are_followed_only_on_this_computer() {
        let dir = std::env::temp_dir().join(format!("soundcraft-stored-paths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 480]] };
        std::fs::write(dir.join("k.wav"), craft_audio::encode(&audio, &EncodeOptions::default()).unwrap()).unwrap();
        let mut saved = Session::default();
        let t = saved.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let src = add_source(&mut saved, "k", audio, Some("../k.wav"), FileFormat::Wav);
        let id = saved.new_clip_id();
        crate::edit::place_clip(&mut saved, t, Clip::audio(id, "k", src, 0, 0, 480));
        // In a folder of its own, so a movie named `k.wav` is not relinked to a file beside it.
        std::fs::create_dir_all(dir.join("s")).unwrap();
        let path = dir.join("s").join("Song.scraft").to_string_lossy().into_owned();
        let mut stored = vec![r"\\192.0.2.1\share\x.wav".to_string(), "file://192.0.2.1/s/x.wav".to_string()];
        // Linux reads `//tmp/…` as the local `/tmp/…`, so only the path check keeps it from being read.
        if cfg!(unix) {
            stored.push(format!("/{}", dir.join("k.wav").display()));
        }
        let refused = |m: &str| m.contains("not opened: the path is on another computer");
        for p in stored {
            let mut s = saved.clone();
            s.sources[0].path.clone_from(&p);
            let id = SourceId(s.alloc());
            s.videos.push(soundcraft_model::VideoSource {
                id,
                name: "x".into(),
                path: p.clone(),
                width: 0,
                height: 0,
                frame_rate: 0.0,
                duration: 0.0,
                codec: String::new(),
                offline: None,
            });
            std::fs::write(&path, s.to_json().unwrap()).unwrap();
            let mut r = Engine::default();
            let missing = open_session(&mut r, &path).unwrap();
            assert_eq!(missing.iter().filter(|m| refused(m)).count(), 2, "{p}: {missing:?}");
            assert!(r.session().pool.get(r.session().sources[0].id).is_none(), "{p}");
            assert!(r.session().videos[0].offline.is_some(), "{p}");
            let mut into = Engine::default();
            let imported = into.execute("file.import_session_data", &json!({"path": path})).unwrap();
            assert!(imported["missing"].as_array().unwrap().iter().any(|m| m.as_str().is_some_and(refused)), "{p}: {imported}");
            assert!(into.session().pool.get(into.session().sources[0].id).is_none(), "{p}");
        }
        // A path relative to the session opens.
        std::fs::write(&path, saved.to_json().unwrap()).unwrap();
        let mut r = Engine::default();
        assert!(open_session(&mut r, &path).unwrap().is_empty());
        assert!(r.session().pool.get(r.session().sources[0].id).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every outcome of [`relink_videos`] for a movie: its file is there; it is gone but a file of
    /// the same name is next to the session or in its `Video Files` (relinked); it is gone with
    /// no copy (offline, path kept); its stored path is refused, with or without such a copy.
    #[test]
    fn each_movie_is_kept_relinked_or_offline() {
        let dir = std::env::temp_dir().join(format!("soundcraft-relink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Movies")).unwrap();
        std::fs::create_dir_all(dir.join("Video Files")).unwrap();
        for f in ["Movies/here.mov", "near.mov", "Video Files/filed.mov", "remote_copy.mov"] {
            std::fs::write(dir.join(f), b"movie").unwrap();
        }
        let session = dir.join("Song.scraft");
        let mut s = Session::default();
        let stored = [
            "Movies/here.mov",
            "Old/near.mov",
            "Old/filed.mov",
            "Old/gone.mov",
            "file://192.0.2.1/s/remote.mov",
            "file://192.0.2.1/s/remote_copy.mov",
        ];
        for path in stored {
            let id = SourceId(s.alloc());
            s.videos.push(soundcraft_model::VideoSource {
                id,
                name: path.into(),
                path: path.into(),
                width: 0,
                height: 0,
                frame_rate: 0.0,
                duration: 0.0,
                codec: String::new(),
                offline: None,
            });
        }
        let missing = relink_videos(&mut s, &session);
        let got: Vec<(String, Option<String>)> = s.videos.iter().map(|v| (v.path.clone(), v.offline.clone())).collect();
        let at = |f: &str| dir.join(f).to_string_lossy().into_owned();
        assert_eq!(got[0], (stored_path("Movies/here.mov", &session).unwrap().to_string_lossy().into_owned(), None));
        assert_eq!(got[1], (at("near.mov"), None));
        // Joined part by part, as `relink_videos` does: `join("Video Files/filed.mov")` keeps the `/`,
        // which differs from the relinked path on Windows.
        assert_eq!(got[2], (dir.join("Video Files").join("filed.mov").to_string_lossy().into_owned(), None));
        assert_eq!(got[3], ("Old/gone.mov".into(), Some("file not found".into())));
        assert_eq!(got[4].0, stored[4]);
        assert!(got[4].1.as_deref().is_some_and(|why| why.starts_with("not opened:")), "{:?}", got[4]);
        assert_eq!(got[5], (at("remote_copy.mov"), None));
        assert_eq!(missing.len(), 2, "{missing:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_movie_is_offline_and_keeps_its_stored_path() {
        // The stored path is relative to the session and names no file. The movie is offline, so
        // the Video track never opens the stored string (the working directory would resolve
        // it), and the string is kept: saved into another folder, the session finds the movie
        // once it is back there under the same relative path.
        let dir = std::env::temp_dir().join(format!("soundcraft-missing-movie-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (first, moved) = (dir.join("a"), dir.join("b"));
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(moved.join("Movies")).unwrap();
        let mut s = Session::default();
        let id = SourceId(s.alloc());
        s.videos.push(soundcraft_model::VideoSource {
            id,
            name: "gone".into(),
            path: "Movies/gone.mov".into(),
            width: 0,
            height: 0,
            frame_rate: 0.0,
            duration: 0.0,
            codec: String::new(),
            offline: None,
        });
        let session = first.join("Song.scraft");
        std::fs::write(&session, s.to_json().unwrap()).unwrap();
        let mut e = Engine::default();
        let missing = open_session(&mut e, &session).unwrap();
        assert_eq!(missing, vec![format!("{} (video)", stored_path("Movies/gone.mov", &session).unwrap().display())]);
        let v = &e.session().videos[0];
        assert_eq!((v.path.as_str(), v.offline.as_deref()), ("Movies/gone.mov", Some("file not found")));
        // Saved next to the movie's new home, the session opens it.
        let session = moved.join("Song.scraft");
        save_session(&mut e, session.to_str().unwrap()).unwrap();
        std::fs::write(moved.join("Movies").join("gone.mov"), b"movie").unwrap();
        let mut r = Engine::default();
        assert!(open_session(&mut r, &session).unwrap().is_empty());
        let v = &r.session().videos[0];
        assert_eq!(v.path, stored_path("Movies/gone.mov", &session).unwrap().to_string_lossy());
        assert!(v.offline.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(all(test, unix))]
mod pipe_tests {
    use super::super::{AudioBuffer, FileFormat};
    use super::*;
    use serde_json::json;

    #[test]
    fn a_pipe_named_as_media_is_refused_not_waited_on() {
        let dir = std::env::temp_dir().join(format!("soundcraft-pipe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("pipe.wav");
        assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
        let mut s = Session::default();
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 10]] };
        add_source(&mut s, "pipe", audio, Some(&fifo.to_string_lossy()), FileFormat::Wav);
        let path = dir.join("Song.scraft").to_string_lossy().into_owned();
        std::fs::write(&path, s.to_json().unwrap()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let pipe = fifo.to_string_lossy().into_owned();
        std::thread::spawn(move || {
            let mut e = Engine::default();
            let imported = e.execute("file.import_audio", &json!({"path": pipe})).is_ok();
            let _ = tx.send((imported, open_session(&mut e, &path).map_err(|err| err.to_string())));
        });
        let (imported, opened) = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert!(!imported);
        assert_eq!(opened.unwrap(), [fifo.display().to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
