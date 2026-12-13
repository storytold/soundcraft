//! Media Folders and the media catalog: session audio found by the identity embedded in its file
//! (a Broadcast Wave or MXF file-package UMID), so a recording moved between drives is found
//! again and a different file at its old path is not taken for it.
//!
//! The folders belong to this computer ([`Settings`]), never to a session. Only
//! [`Refresh`] searches them: opening a session looks identified audio up in what the last search
//! found, and only when it isn't where the session saved it.

mod verified;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use craft_media::mxf::{self, SoundFormat, TrackKind};
use craft_media_catalog::{Availability, Candidate, Catalog, Identity, MediaInfo, MediaKind, ScanMode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use soundcraft_model::{FileFormat, MediaIdentity, Session, Source, SourceAudio, SourceId};

use super::import::{MAX_IMPORT_SAMPLES, at_rate};
use crate::{Engine, EngineError, Result, file_access};

/// This computer's Media Folders. Off by default: nothing is searched until it is turned on.
#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub enabled: bool,
    /// The folders searched, with the folders inside them.
    pub folders: Vec<PathBuf>,
    /// The folder to play from when several hold the same recording.
    pub preferred: Option<PathBuf>,
}

fn error(e: impl std::fmt::Display) -> EngineError {
    EngineError::Io(e.to_string())
}

impl Settings {
    pub fn validate(&self) -> Result<()> {
        for folder in &self.folders {
            if !folder.is_absolute() || folder.components().any(|p| p == Component::ParentDir) {
                return Err(error(format!("{}: a Media Folder needs a full path", folder.display())));
            }
            super::check_media_folder(folder)?;
        }
        if self.preferred.as_ref().is_some_and(|p| !self.folders.contains(p)) {
            return Err(error("the preferred folder must be one of the Media Folders"));
        }
        Ok(())
    }

    /// Whether `path` is inside a Media Folder that is in use.
    pub(crate) fn holds(&self, path: &Path) -> bool {
        self.enabled
            && super::canonical_path(path).is_ok_and(|path| self.folders.iter().any(|f| super::canonical_path(f).is_ok_and(|f| path.starts_with(f))))
    }
}

/// The catalog kept at `index`, or one in memory when there is no such file to keep: a host
/// without a profile, or automation confined to folders. The flag is whether it was kept.
fn open_catalog(index: Option<&Path>) -> Result<(Catalog, bool)> {
    match index.filter(|_| file_access::current().is_none()) {
        Some(path) => {
            if let Some(parent) = path.parent() {
                super::make_dir(parent)?;
            }
            Ok((Catalog::open(path).map_err(error)?, true))
        }
        None => Ok((Catalog::in_memory().map_err(error)?, false)),
    }
}

fn key(identity: &MediaIdentity) -> Identity {
    match identity {
        MediaIdentity::BroadcastWave(id) => Identity::BroadcastWave(*id),
        MediaIdentity::Mxf { file_package_umid, .. } => Identity::MxfFilePackage(*file_package_umid),
    }
}

fn identity(key: Identity, info: &MediaInfo) -> MediaIdentity {
    match key {
        Identity::BroadcastWave(id) => MediaIdentity::BroadcastWave(id),
        Identity::MxfFilePackage(uid) => MediaIdentity::Mxf {
            file_package_umid: uid,
            aaf_source_slot: None,
            mxf_track_id: info.mxf_track_id,
            material_package_umid: info.material_package_umid,
        },
    }
}

/// The identity of the audio file at `path` when it is in a Media Folder in use and has one.
pub(crate) fn identify(path: &Path, settings: &Settings) -> Option<MediaIdentity> {
    if !settings.holds(path) {
        return None;
    }
    let (id, info) = Catalog::identify(path).ok()??;
    (info.kind == MediaKind::Audio).then(|| identity(id, &info))
}

/// Finds identified recordings in what the last search of the Media Folders found. The catalog is
/// opened at the first lookup, so a session with its files in place never touches it.
pub(crate) struct Finder {
    settings: Settings,
    index: Option<PathBuf>,
    catalog: Option<std::result::Result<Catalog, String>>,
}

impl Finder {
    pub(crate) fn new(e: &Engine) -> Self {
        let mut finder = Self::for_import(e);
        finder.settings.enabled &= !e.defer_catalog;
        finder
    }

    /// During AAF import there is no trusted digest yet. Check for conflicting copies
    /// before accepting the first one, even in hosts that defer session-open searches.
    pub(crate) fn for_import(e: &Engine) -> Self {
        Self { settings: e.media_catalog.clone(), index: e.catalog_index.clone(), catalog: None }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.settings.enabled
    }

    /// A verified copy of the recording, and its digest. With `expected`, only those exact bytes
    /// count; without it, every copy must hold the same bytes.
    pub(crate) fn find(&mut self, identity: &MediaIdentity, expected: Option<[u8; 32]>) -> Result<(PathBuf, [u8; 32])> {
        choose(self.candidates(identity)?, &self.settings, expected)
    }

    /// Where the recording is now: at `path`, or in the Media Folders. No audio is decoded.
    pub(crate) fn peek(&mut self, identity: &MediaIdentity, path: &Path) -> Result<PathBuf> {
        let there = file_access::check_read(path).map_err(error).and_then(|()| Catalog::identify(path).map_err(error));
        match there {
            Ok(Some((id, info))) if id == key(identity) && info.kind == MediaKind::Audio => {
                // Only hash the hint when there are catalog entries to compare.
                self.check_copies(identity, path, || {
                    let mut hash = blake3::Hasher::new();
                    hash.update_reader(super::open_regular(path)?).map_err(error)?;
                    Ok(*hash.finalize().as_bytes())
                })?;
                Ok(path.to_owned())
            }
            _ if self.enabled() => self.find(identity, None).map(|(path, _)| path),
            _ => Err(error(format!("{}: not found", path.display()))),
        }
    }

    /// An error when a Media Folder holds other audio under the identity of the file at `path`,
    /// whose digest is `digest`.
    pub(crate) fn agrees(&mut self, identity: &MediaIdentity, path: &Path, digest: [u8; 32]) -> Result<()> {
        self.check_copies(identity, path, || Ok(digest))
    }

    fn check_copies(&mut self, identity: &MediaIdentity, path: &Path, digest: impl FnOnce() -> Result<[u8; 32]>) -> Result<()> {
        if !self.enabled() {
            return Ok(());
        }
        let candidates = self.candidates(identity)?;
        if candidates.is_empty() {
            return Ok(());
        }
        let digest = digest()?;
        let others: Vec<_> = candidates.into_iter().filter(|c| c.blake3 != digest).collect();
        if others.is_empty() {
            return Ok(());
        }
        Err(error(format!("conflict: several files have this recording's ID and different audio: {}, {}", path.display(), paths(&others))))
    }

    /// The audio files of the recording in the Media Folders.
    fn candidates(&mut self, identity: &MediaIdentity) -> Result<Vec<Candidate>> {
        let (settings, index) = (&self.settings, self.index.as_deref());
        let catalog = self.catalog.get_or_insert_with(|| {
            let open = || -> Result<Catalog> {
                let (mut catalog, kept) = open_catalog(index)?;
                if !kept {
                    settings.validate()?;
                    catalog.scan(&settings.folders, ScanMode::Incremental, || false).map_err(error)?;
                }
                Ok(catalog)
            };
            open().map_err(|err| err.to_string())
        });
        let catalog = catalog.as_ref().map_err(|err| error(format!("the media catalog can't be read: {err}")))?;
        let candidates = catalog.lookup(key(identity)).map_err(error)?.candidates;
        // A folder removed since the last search is out of it at once.
        let listed = |root: &Path| self.settings.folders.iter().any(|f| f.components().eq(root.components()));
        Ok(candidates.into_iter().filter(|c| listed(&c.root) && c.media.kind == MediaKind::Audio).collect())
    }
}

fn choose(found: Vec<Candidate>, settings: &Settings, expected: Option<[u8; 32]>) -> Result<(PathBuf, [u8; 32])> {
    let Some(first) = found.first() else {
        return Err(error("not found in the Media Folders. Scan them if it was added since"));
    };
    let wanted = expected.unwrap_or(first.blake3);
    let (copies, others): (Vec<_>, Vec<_>) = found.iter().partition(|c| c.blake3 == wanted);
    if expected.is_none() && !others.is_empty() {
        return Err(error(format!("conflict: several files have this recording's ID and different audio: {}", paths(&found))));
    }
    let preferred = |root: &PathBuf| settings.preferred.as_ref() == Some(root);
    let verified = copies.iter().filter(|c| c.availability == Availability::Verified);
    match verified.min_by_key(|c| !preferred(&c.root)) {
        Some(c) => Ok((c.path.clone(), c.blake3)),
        None if !others.is_empty() => Err(error(format!("conflict: this recording's ID is on different audio: {}", paths(others)))),
        None if copies.iter().all(|c| c.availability == Availability::Offline) => {
            Err(error(format!("its Media Folder isn't connected: {}", first.root.display())))
        }
        None => Err(error("its file changed since the last search. Scan the Media Folders")),
    }
}

fn paths<'a>(found: impl IntoIterator<Item = &'a Candidate>) -> String {
    found.into_iter().map(|c| c.path.display().to_string()).collect::<Vec<_>>().join(", ")
}

/// Audio read from a file whose identity was checked.
pub(crate) struct Loaded {
    pub audio: Arc<SourceAudio>,
    pub digest: [u8; 32],
    /// The file's format and its time stamp at the session's rate.
    pub metadata: (FileFormat, u64),
}

/// AAF preflight, in f32 samples. Short mono recordings are decoded in full.
/// Long ones retain a block cache, one verification block, block hashes and
/// a waveform overview (min, max, power). Allow for vector growth. Keep the
/// original per-file ceiling even when the file can stream.
pub(crate) fn linked_cost(frames: u64) -> Option<u64> {
    use soundcraft_mix::{OVERVIEW_FRAMES, STREAM_BLOCK, STREAM_CACHE_BLOCKS};
    if frames > MAX_IMPORT_SAMPLES as u64 {
        return None;
    }
    if frames < super::session::stream_min_samples() {
        return Some(frames);
    }
    let cache = (STREAM_BLOCK * STREAM_CACHE_BLOCKS) as u64;
    let verification = (verified::BLOCK / size_of::<f32>()) as u64;
    let overview = frames.div_ceil(OVERVIEW_FRAMES as u64) * 6;
    // One 32-byte hash per verification block at up to four bytes per PCM sample.
    let hashes = frames.div_ceil(verification) * 2 * (size_of::<blake3::Hash>() / size_of::<f32>()) as u64;
    Some(cache + verification + overview + hashes)
}

/// Verify and decode from one handle. A linked file always has a digest after import,
/// even when there is no embedded identity to check or look up in the catalog.
pub(crate) fn load(
    path: &Path,
    identity: Option<&MediaIdentity>,
    expected: Option<[u8; 32]>,
    rate: u32,
    whole: bool,
    aaf_frames: Option<u64>,
) -> Result<Loaded> {
    let fail = |why: &dyn std::fmt::Display| error(format!("{}: {why}", path.display()));
    file_access::check_read(path).map_err(error)?;
    let (verified, digest) = verified::Verified::new(super::open_regular(path)?).map_err(|e| fail(&e))?;
    if expected.is_some_and(|d| d != digest) {
        return Err(fail(&"its audio changed since the session was saved"));
    }
    let bytes = Arc::new(verified);
    let threshold = super::session::stream_min_samples();
    let other = "this is a different recording from the one the session used";
    let (audio, metadata) = match identity {
        Some(MediaIdentity::Mxf { file_package_umid, mxf_track_id, .. }) => {
            let file = mxf::open(&bytes).map_err(|e| fail(&e))?;
            let track = file
                .op_atom_track_by_package(file_package_umid, TrackKind::Sound)
                .filter(|t| mxf_track_id.is_none_or(|id| id == t.track_id))
                .ok_or_else(|| fail(&other))?;
            let sound = track.sound.as_ref().ok_or_else(|| fail(&"no audio"))?;
            let r = sound.sample_rate;
            let integral_rate = (r.den > 0 && r.num > 0 && r.num % r.den == 0).then(|| u32::try_from(r.num / r.den).ok()).flatten();
            let (SoundFormat::Pcm, Some(sample_rate)) = (track.sound_format, integral_rate) else {
                return Err(fail(&"only PCM audio at a whole sample rate can be linked"));
            };
            let frames = usize::try_from(track.stored_sample_frames()).map_err(|e| fail(&e))?;
            // The import plan is untrusted. Check the header before a short
            // file can trigger an unexpected decode or resample.
            if aaf_frames.is_some_and(|n| n != frames as u64 || rate != sample_rate) {
                return Err(fail(&"recording length or sample rate differs from the AAF"));
            }
            if !whole && rate == sample_rate && frames as u64 >= threshold && frames > 0 {
                // op_atom_track_by_package requires exactly one mono sound track.
                let audio = soundcraft_mix::open_streamed_mono(path, rate, frames as u64, move |start, len| {
                    file.read_pcm(&bytes, 0, start, len).map_err(|e| e.to_string())?.pop().ok_or_else(|| "missing mono audio".to_string())
                })
                .map_err(|e| fail(&e))?;
                return Ok(Loaded { audio, digest, metadata: (FileFormat::Mxf, 0) });
            }
            if frames == 0 || frames.saturating_mul(usize::try_from(sound.channels).unwrap_or(usize::MAX)) > MAX_IMPORT_SAMPLES {
                return Err(fail(&"file is empty or too large to load"));
            }
            let channels = file.read_pcm(&bytes, 0, 0, frames).map_err(|e| fail(&e))?;
            (craft_audio::AudioBuffer { sample_rate, channels }, (FileFormat::Mxf, 0))
        }
        Some(MediaIdentity::BroadcastWave(_)) | None => {
            let ext = path.extension().and_then(std::ffi::OsStr::to_str).map(str::to_ascii_lowercase);
            let mut dec = craft_audio::Decoder::open(bytes.clone(), ext.as_deref(), &Default::default()).map_err(|e| fail(&e))?;
            let info = dec.info();
            if let Some(MediaIdentity::BroadcastWave(id)) = identity
                && info.bwf.as_ref().and_then(|b| b.umid.as_deref()) != Some(id)
            {
                return Err(fail(&other));
            }
            let metadata = super::import::metadata(info, rate);
            let samples = info.frames.saturating_mul(u64::from(info.channels));
            if !whole
                && info.channels <= soundcraft_mix::MAX_STREAM_CHANNELS
                && info.sample_rate == rate
                && samples >= threshold
                && dec.length_known()
                && matches!(info.container, craft_audio::Container::Wav | craft_audio::Container::Aiff)
                && info.codec == craft_audio::CodecId::Pcm
            {
                let audio = soundcraft_mix::open_streamed_audio(path, rate, threshold, bytes, ext, dec)
                    .map_err(|e| fail(&e))?
                    .ok_or_else(|| fail(&"cannot stream recording"))?;
                return Ok(Loaded { audio, digest, metadata });
            }
            let mut audio = craft_audio::AudioBuffer { sample_rate: info.sample_rate, channels: vec![Vec::new(); usize::from(info.channels)] };
            while let Some(block) = dec.next_block().map_err(|e| fail(&e))? {
                if block.num_channels() != audio.num_channels()
                    || audio.frames().saturating_add(block.frames()).saturating_mul(audio.channels.len()) > MAX_IMPORT_SAMPLES
                {
                    return Err(fail(&"invalid channel count or file too large to load"));
                }
                for (out, samples) in audio.channels.iter_mut().zip(block.channels) {
                    out.extend(samples);
                }
            }
            (audio, metadata)
        }
    };
    let audio = at_rate(audio, rate, MAX_IMPORT_SAMPLES).map_err(|e| fail(&e.message("too large to load")))?;
    if audio.frames() == 0 {
        return Err(fail(&"no audio"));
    }
    Ok(Loaded { audio: Arc::new(SourceAudio::new(audio)), digest, metadata })
}

/// [`load`] for a source of a session at `rate`: the recording must be as long and wide as the
/// one the session used.
pub(crate) fn load_source(src: &Source, path: &Path, rate: u32, whole: bool) -> Result<Loaded> {
    let loaded = load(path, src.media_identity.as_ref(), src.reference.digest, rate, whole, None)?;
    let same_length = src.sample_rate != rate || soundcraft_mix::source_frames(&loaded.audio) as u64 == src.frames;
    if !same_length || loaded.audio.buffer.num_channels() != src.channels {
        return Err(error(format!("{}: its length or channels differ from the session's", path.display())));
    }
    Ok(loaded)
}

/// A file found in the Media Folders.
#[derive(Debug, Clone, Serialize)]
pub struct MediaFile {
    pub path: PathBuf,
    pub audio: bool,
    pub codec: String,
}

/// A search of the Media Folders, then of every recording the session is missing. It borrows
/// nothing and reads whole files: an app runs it off the UI thread and gives the result to
/// [`Refreshed::apply`].
pub struct Refresh {
    settings: Settings,
    index: Option<PathBuf>,
    rate: u32,
    missing: Vec<Source>,
    samples: std::collections::HashSet<SourceId>,
    roots: Option<Arc<file_access::AutomationRoots>>,
}

/// What a [`Refresh`] found.
pub struct Refreshed {
    pub files: Vec<MediaFile>,
    /// Files that look like media and can't be read, with why.
    pub rejected: Vec<String>,
    /// Media Folders that aren't connected.
    pub offline: Vec<PathBuf>,
    rate: u32,
    found: Vec<(Source, std::result::Result<(PathBuf, [u8; 32], Arc<SourceAudio>), String>)>,
}

impl Refresh {
    pub fn new(e: &Engine) -> Result<Self> {
        if !e.media_catalog.enabled {
            return Err(error("turn on the Media Catalog in Preferences first"));
        }
        e.media_catalog.validate()?;
        let s = e.session();
        let missing = s.sources.iter().filter(|src| src.media_identity.is_some() && !s.pool.contains(src.id)).cloned().collect();
        // apply() also restores audio in saved and historical sessions. Undo can bring a
        // cleared Sampler back, and the instrument needs the full buffer.
        let samples = [s, e.saved.as_ref()]
            .into_iter()
            .chain(e.undo.iter().chain(&e.redo).map(|entry| entry.doc.as_ref()))
            .flat_map(|doc| doc.tracks.iter())
            .filter_map(|t| t.instrument.as_ref()?.sample)
            .collect();
        Ok(Self {
            settings: e.media_catalog.clone(),
            index: e.catalog_index.clone(),
            rate: s.sample_rate.hz(),
            missing,
            samples,
            roots: file_access::current(),
        })
    }

    /// Runs it. `cancelled` is asked often; an ended search changes nothing.
    pub fn run(self, cancelled: impl FnMut() -> bool) -> Result<Refreshed> {
        let roots = self.roots.clone();
        file_access::confine(roots.as_ref(), || self.scan(cancelled))
    }

    fn scan(self, mut cancelled: impl FnMut() -> bool) -> Result<Refreshed> {
        let (mut catalog, _) = open_catalog(self.index.as_deref())?;
        let report = catalog.scan(&self.settings.folders, ScanMode::Incremental, &mut cancelled).map_err(error)?;
        let files = catalog.inventory().map_err(error)?;
        let files = files.into_iter().map(|(_, path, m)| MediaFile { path, audio: m.kind == MediaKind::Audio, codec: m.codec }).collect();
        let mut finder = Finder { settings: self.settings, index: self.index, catalog: Some(Ok(catalog)) };
        let mut found = Vec::new();
        let mut cache = HashMap::new();
        for src in self.missing {
            if cancelled() {
                return Err(error(craft_media_catalog::Error::Cancelled));
            }
            let Some(identity) = &src.media_identity else { continue };
            // The lookup and decode depend on the package and observed track, not the source id or old path.
            let recording = match identity {
                MediaIdentity::BroadcastWave(id) => (Some(id.identifier), id.source_pack, None),
                MediaIdentity::Mxf { file_package_umid, mxf_track_id, .. } => (None, *file_package_umid, *mxf_track_id),
            };
            let whole = self.samples.contains(&src.id);
            let key = (recording, src.reference.digest, src.sample_rate, src.frames, src.channels, whole);
            let loaded = cache
                .entry(key)
                .or_insert_with(|| {
                    finder
                        .find(identity, src.reference.digest)
                        .and_then(|(path, _)| load_source(&src, &path, self.rate, whole).map(|l| (path, l.digest, l.audio)))
                        .map_err(|err| err.to_string())
                })
                .clone();
            found.push((src, loaded));
        }
        Ok(Refreshed {
            files,
            rejected: report.rejected.into_iter().map(|(p, why)| format!("{}: {why}", p.display())).collect(),
            offline: report.offline_roots,
            rate: self.rate,
            found,
        })
    }
}

impl Refreshed {
    /// Brings the recordings found online in `e`'s session. It may have been edited, or another
    /// opened, since the search began: only a source that is still missing the same recording
    /// changes. Returns the ids of the sources brought online.
    pub fn apply(&self, e: &mut Engine) -> Vec<SourceId> {
        let found: HashMap<SourceId, _> = self.found.iter().map(|(src, loaded)| (src.id, (src, loaded))).collect();
        let waiting = |s: &Session, now: &Source| {
            found
                .get(&now.id)
                .filter(|(src, _)| {
                    s.sample_rate.hz() == self.rate
                        && !s.pool.contains(now.id)
                        && now.media_identity == src.media_identity
                        && now.reference.digest == src.reference.digest
                        && (now.sample_rate, now.frames, now.channels) == (src.sample_rate, src.frames, src.channels)
                })
                .map(|(_, loaded)| *loaded)
        };
        let s = e.session();
        let online = s.sources.iter().filter(|src| waiting(s, src).is_some_and(|l| l.is_ok())).map(|src| src.id).collect();
        if !found.is_empty() {
            // Undo and Redo hold the session as it was, with the recording still missing: they get it too.
            e.update_media(
                |s| s.sources.iter().any(|src| waiting(s, src).is_some()),
                |s| {
                    for i in 0..s.sources.len() {
                        let Some((id, loaded)) = s.sources.get(i).and_then(|src| Some((src.id, waiting(s, src)?))) else { continue };
                        if let Ok((_, _, audio)) = loaded {
                            s.pool.insert(id, Arc::clone(audio));
                        }
                        if let Some(src) = s.sources.get_mut(i) {
                            // A deferred Import Session Data can bring a donor at a different rate.
                            // Use the decoded dimensions just as the synchronous importer does.
                            if let Ok((_, digest, audio)) = loaded {
                                src.reference.digest.get_or_insert(*digest);
                                src.sample_rate = self.rate;
                                src.frames = soundcraft_mix::source_frames(audio) as u64;
                            }
                            src.reference.location = Some(loaded.as_ref().map(|(path, ..)| path.clone()).map_err(Clone::clone));
                        }
                    }
                },
            );
        }
        online
    }

    /// The result of `media.refresh`.
    pub fn report(&self, online: &[SourceId]) -> Value {
        json!({"files": self.files, "rejected": self.rejected, "offline_folders": self.offline, "brought_online": online})
    }
}
