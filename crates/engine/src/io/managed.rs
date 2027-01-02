//! Media Folders and the media catalog: session audio found by the identity embedded in its file
//! (a Broadcast Wave or MXF file-package UMID), so a recording moved between drives is found
//! again and a different file at its old path is not taken for it.
//!
//! The folders belong to this computer ([`Settings`]), never to a session. A refresh or an
//! unverified MXF lookup searches them. Saved digests can use the last scan.

mod verified;
use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use craft_media::mxf::{self, SoundFormat, TrackKind};
use craft_media_catalog::{Availability, Candidate, Catalog, Identity, MediaInfo, MediaKind, ScanMode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use soundcraft_model::{ChannelFormat, FileFormat, MediaIdentity, Session, Source, SourceAudio, SourceId};

use super::Hold;
use super::import::{DecodedAudioUse, MAX_IMPORT_SAMPLES, at_rate, limit_within};
use crate::{Engine, EngineError, Result, SrcQuality, file_access};

/// This computer's Media Folders. Off by default: nothing is searched until it is turned on.
#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub enabled: bool,
    /// The folders searched, with the folders inside them.
    pub folders: Vec<PathBuf>,
    /// The folder to play from when several hold the same recording.
    pub preferred: Option<PathBuf>,
    /// The folder recordings are made in, instead of the session's own.
    pub record_to: Option<PathBuf>,
    /// Where the drive of each folder was mounted when it was last seen, for the folders on a
    /// drive mounted in a folder ([`super::mount_of`]). An unplugged drive can leave that mount point
    /// behind as an ordinary folder on the system disk, which this tells from the Media Folder.
    /// SoundCraft fills it in: `media.configure` ignores what it is given here.
    pub mounts: BTreeMap<PathBuf, PathBuf>,
}

fn error(e: impl std::fmt::Display) -> EngineError {
    EngineError::Io(e.to_string())
}

impl Settings {
    pub fn validate(&self) -> Result<()> {
        self.validate_search()?;
        if let Some(folder) = &self.record_to {
            file_access::check_write(folder).map_err(error)?;
        }
        Ok(())
    }

    fn validate_search(&self) -> Result<()> {
        for folder in &self.folders {
            if !folder.is_absolute() || folder.components().any(|p| p == Component::ParentDir) {
                return Err(error(format!("{}: a Media Folder needs a full path", folder.display())));
            }
            super::check_media_folder(folder)?;
        }
        if self.preferred.as_ref().is_some_and(|p| !self.folders.contains(p)) {
            return Err(error("the preferred folder must be one of the Media Folders"));
        }
        if self.record_to.as_ref().is_some_and(|folder| !self.folders.contains(folder)) {
            return Err(error("the recording folder must be one of the Media Folders"));
        }
        Ok(())
    }

    /// An error unless `folder` is a Media Folder in use that audio can be written to now.
    pub(crate) fn check_destination(&self, folder: &Path) -> Result<()> {
        if !self.enabled || !self.folders.iter().any(|f| f == folder) {
            return Err(error(format!("{}: not one of the Media Folders in use", folder.display())));
        }
        super::check_folder(folder)?;
        if let Some(folder) = self.away_at(folder) {
            return Err(error(format!(
                "the Media Folder isn't connected: {}. Its drive is away and left a folder with the same name on this computer. Connect the drive. If it still isn't found, move that folder somewhere else and connect the drive again. Or, to use the folder that is there now, remove it from the Media Folders and add it again",
                folder.display()
            )));
        }
        Ok(())
    }

    /// Whether Media Folder `folder` was on a drive that isn't mounted now, whatever is at its
    /// path. A folder never seen on one is taken as it is, unless it is inside one whose drive is
    /// away: then it is part of what that drive left behind.
    pub(crate) fn drive_away(&self, folder: &Path) -> bool {
        self.away_at(folder).is_some()
    }

    /// The Media Folder whose drive is away, `folder` or the innermost one around it that was seen on
    /// a drive, by its name or by where a link leads. That one is removed and added again to use what is there now.
    fn away_at(&self, folder: &Path) -> Option<&PathBuf> {
        let here = super::resolved(folder);
        let around =
            self.mounts.iter().map(|(f, mount)| (f, super::resolved(f), mount)).filter(|(f, at, _)| folder.starts_with(f) || here.starts_with(at));
        let (at, _, mount) = around.max_by_key(|(f, at, _)| (at.components().count(), *f == folder))?;
        if super::mount_of(mount).as_ref() == Some(mount) {
            return None;
        }
        // Another drive can be mounted inside the folder that was left behind.
        let other = at != folder && super::mount_of(folder).is_some_and(|m| m.starts_with(mount));
        (!other).then_some(at)
    }

    /// Remember the drive Media Folder `folder` is on, for [`Settings::drive_away`]. While that
    /// drive is away, what is remembered stays.
    pub fn remember_drive(&mut self, folder: &Path) {
        if !self.drive_away(folder)
            && let Some(mount) = super::mount_of(folder)
        {
            self.mounts.insert(folder.to_owned(), mount);
        }
    }

    /// These settings, checked, to use instead of `old`. The drives of the folders in both stay
    /// remembered; a folder that is new is taken as it is now.
    pub fn replacing(mut self, old: &Settings) -> Result<Settings> {
        self.validate()?;
        self.mounts = old.mounts.iter().filter(|(f, _)| self.folders.contains(f)).map(|(f, m)| (f.clone(), m.clone())).collect();
        for folder in self.folders.clone() {
            self.remember_drive(&folder);
        }
        Ok(self)
    }

    /// Whether `path` is inside a Media Folder that is in use.
    pub(crate) fn holds(&self, path: &Path) -> bool {
        self.enabled && super::canonical_path(path).is_ok_and(|path| self.holds_resolved(&path))
    }

    /// [`Settings::holds`], also for a folder that isn't there yet, and for a Media Folder that
    /// isn't: each is then placed in the folder it would be made in. A Media Folder that automation
    /// may not look at counts as holding it, as it might; one on a drive that isn't there doesn't.
    /// A Media Folder that isn't there counts when its last name differs only in case, as on a
    /// file system that ignores it it would be the same folder.
    pub(crate) fn would_hold(&self, folder: &Path) -> bool {
        let place = |p: &Path| super::canonical_path(p).ok().or_else(|| Some(super::canonical_path(p.parent()?).ok()?.join(p.file_name()?)));
        // A folder that isn't there has the case it was written in, and where names don't differ by
        // case it may be another spelling of the one asked about: it counts then too.
        let within = |at: &Path, f: &Path| {
            if super::canonical_path(f).is_ok() {
                return place(f).is_some_and(|f| at.starts_with(f));
            }
            place(f).is_some_and(|f| {
                let (Some(parent), Some(name)) = (f.parent(), f.file_name()) else { return at.starts_with(&f) };
                let same = |a: &std::ffi::OsStr| a == name || a.to_string_lossy().to_lowercase() == name.to_string_lossy().to_lowercase();
                at.strip_prefix(parent).ok().and_then(|rest| rest.components().next()).is_some_and(|first| same(first.as_os_str()))
            })
        };
        self.enabled && place(folder).is_some_and(|at| self.folders.iter().any(|f| file_access::check_read(f).is_err() || within(&at, f)))
    }

    /// [`Settings::holds`] for a path that is already real (links followed): it isn't checked
    /// again as text, where a mapped drive's real path names its share. What is in the folder a
    /// drive that is away left behind isn't in the Media Folder, nor in one around it.
    fn holds_resolved(&self, resolved: &Path) -> bool {
        self.enabled && self.around(resolved).is_some_and(|f| !self.drive_away(f))
    }

    /// The innermost Media Folder around `resolved`, a real path.
    fn around(&self, resolved: &Path) -> Option<&PathBuf> {
        self.folders
            .iter()
            .filter_map(|f| super::canonical_path(f).ok().filter(|real| resolved.starts_with(real)).map(|real| (real, f)))
            .max_by_key(|(real, _)| real.components().count())
            .map(|(_, f)| f)
    }

    /// Whether `path` is in the folder left at a Media Folder's path by its drive, which is away.
    pub(crate) fn left_behind(&self, path: &Path) -> bool {
        self.enabled
            && !self.mounts.is_empty()
            && super::canonical_path(path).ok().and_then(|path| self.around(&path)).is_some_and(|f| self.drive_away(f))
    }

    /// The Media Folder the catalog lists the file at `path` under: the innermost one around it.
    fn folder_of(&self, path: &Path) -> Option<&PathBuf> {
        self.folders.iter().filter(|f| path.starts_with(f)).max_by_key(|f| f.components().count())
    }
}

/// Whether automation confined to folders is in force. The local scope of the person's own
/// control channel only refuses network paths by their text; it is not confinement, and its
/// requests keep using and updating the saved catalog.
fn confined() -> bool {
    file_access::current().is_some_and(|r| !r.is_local())
}

/// The catalog kept at `index`, or one in memory when there is no such file to keep: a host
/// without a profile, or automation confined to folders. The flag is whether it was kept.
fn open_catalog(index: Option<&Path>) -> Result<(Catalog, bool)> {
    match index.filter(|_| !confined()) {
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
    scanned: bool,
    import_root: Option<PathBuf>,
    /// What a recording at another rate is converted at ([`Engine::src_quality`]).
    quality: SrcQuality,
}

impl Finder {
    pub(crate) fn new(e: &Engine) -> Self {
        let mut finder = Self::base(e);
        finder.settings.enabled &= !e.defer_catalog;
        finder
    }

    /// During AAF import there is no trusted digest yet. Check for conflicting copies
    /// before accepting the first one, even in hosts that defer session-open searches.
    pub(crate) fn for_import(e: &Engine, media_dir: &Path) -> Self {
        Self { import_root: super::canonical_path(media_dir).ok(), ..Self::base(e) }
    }

    fn base(e: &Engine) -> Self {
        Self {
            settings: e.media_catalog.clone(),
            index: e.catalog_index.clone(),
            catalog: None,
            scanned: false,
            import_root: None,
            quality: e.src_quality(),
        }
    }

    /// Check the selected folder on the opened file, then keep that handle.
    fn open_candidate(&self, path: &Path) -> Result<super::RegularFile> {
        file_access::check_read(path).map_err(error)?;
        let file = super::open_regular(path)?;
        self.check_opened(path, &file)?;
        Ok(file)
    }

    fn check_opened(&self, path: &Path, file: &super::RegularFile) -> Result<()> {
        use same_file::Handle;
        // `path` was checked as given; its real path (on a mapped drive, the share) as a real path.
        let resolved = super::canonical_path(path)?;
        file_access::check_read_canonical(&resolved).map_err(error)?;
        let direct = self.import_root.as_deref().is_some_and(|root| resolved.parent() == Some(root));
        if !direct && !self.settings.holds_resolved(&resolved) {
            return Err(error(format!("{}: outside the selected folders", path.display())));
        }
        let opened = Handle::from_file(file.try_clone().map_err(error)?).map_err(error)?;
        if opened != Handle::from_file(super::open_regular(&resolved)?).map_err(error)? {
            return Err(error(format!("{}: changed while opening", path.display())));
        }
        Ok(())
    }

    /// AAF preflight charged the declared source length. Verify it before
    /// allocating a decoded buffer or building a streamed waveform overview.
    pub(crate) fn load_aaf(&self, src: &Source, path: &Path, selected: Option<[u8; 32]>, rate: u32, stop: &dyn Fn() -> bool) -> Result<Loaded> {
        let file = self.open_candidate(path)?;
        let how = How { described: Some((src.sample_rate, src.channels, src.frames, src.format)), stop };
        let loaded = load_open(file, path, src.media_identity.as_ref(), src.reference.digest.or(selected), Want::streamed(rate, self.quality), how)?;
        check_source(src, path, rate, loaded)
    }

    pub(crate) fn load_candidate(&self, src: &Source, path: &Path, selected: Option<[u8; 32]>, want: Want<'_>) -> Result<Loaded> {
        let file = self.open_candidate(path)?;
        let loaded = load_open(file, path, src.media_identity.as_ref(), src.reference.digest.or(selected), want, How::default())?;
        check_source(src, path, want.rate, loaded)
    }

    pub(crate) fn enabled(&self) -> bool {
        self.settings.enabled
    }

    /// Whether the Media Folders hold a verified copy of the identified recording `src`: the lookup
    /// that opening a session makes when the saved path fails. Unlike [`Finder::new`], it isn't put
    /// off for a host that searches in the background after opening.
    pub(crate) fn holds(e: &Engine, src: &Source) -> bool {
        let mut finder = Self::base(e);
        finder.enabled() && src.media_identity.as_ref().is_some_and(|identity| finder.find(identity, src.reference.digest).is_ok())
    }

    /// A verified copy of the recording, and its digest. With `expected`, only those exact bytes
    /// count; without it, every copy must hold the same bytes.
    pub(crate) fn find(&mut self, identity: &MediaIdentity, expected: Option<[u8; 32]>) -> Result<(PathBuf, [u8; 32])> {
        self.find_until(identity, expected, &|| false)
    }

    /// [`Self::find`], giving up (with an error) once `stop` says to: searching the Media Folders can take a while.
    fn find_until(&mut self, identity: &MediaIdentity, expected: Option<[u8; 32]>, stop: &dyn Fn() -> bool) -> Result<(PathBuf, [u8; 32])> {
        choose(self.candidates(identity, expected.is_none() && matches!(identity, MediaIdentity::Mxf { .. }), stop)?, &self.settings, expected)
    }

    /// A rejected AAF hint survives in the session path, even outside the catalog.
    /// It can veto a substitution, never supply playback outside the Media Folders.
    /// A hint refused by the host path resolver is absent. Never open its raw text.
    /// What a drive that is away left at the saved path isn't the recording, so it vetoes nothing.
    pub(crate) fn find_saved(&mut self, identity: &MediaIdentity, expected: Option<[u8; 32]>, saved: Option<&Path>) -> Result<(PathBuf, [u8; 32])> {
        let (path, digest) = self.find(identity, expected)?;
        if expected.is_none()
            && let MediaIdentity::Mxf { file_package_umid, .. } = identity
            && let Some(saved) = saved
            && path != saved
            && !self.settings.left_behind(saved)
        {
            file_access::check_read(saved).map_err(error)?;
            if saved.try_exists().map_err(error)? {
                let parent = saved.parent().ok_or_else(|| error("missing MXF folder"))?;
                let hint = Self {
                    settings: Settings::default(),
                    index: None,
                    catalog: None,
                    scanned: false,
                    import_root: Some(super::canonical_path(parent)?),
                    quality: self.quality,
                };
                let file = hint.open_candidate(saved)?;
                let mxf = mxf::open(&file).map_err(error)?;
                if mxf.op_atom_track_by_package(file_package_umid, TrackKind::Sound).is_some() && file_digest(file)? != digest {
                    return Err(error(format!(
                        "conflict: {} and {} have the same recording ID and different audio",
                        saved.display(),
                        path.display()
                    )));
                }
            }
        }
        Ok((path, digest))
    }

    /// The file at `path`, when it holds the MXF recording `identity` names. `None` when it isn't
    /// that recording: there is no path, nothing is there, it isn't an MXF or it holds another
    /// recording. An error when the path may not be read, or a file there can't be, so the caller
    /// can't tell whether it is the recording.
    fn open_recording(&self, identity: &MediaIdentity, path: &Path) -> Result<Option<super::RegularFile>> {
        let MediaIdentity::Mxf { file_package_umid, .. } = identity else { return Ok(None) };
        // An AAF hint the host refused to look up is empty.
        if path.as_os_str().is_empty() {
            return Ok(None);
        }
        let file = match self.open_candidate(path) {
            Ok(file) => file,
            // Gone, or a link to nothing, by the time it was opened. A path that may not be read
            // isn't looked up again: its refusal stands.
            Err(_) if file_access::check_read(path).is_ok() && matches!(path.try_exists(), Ok(false)) => return Ok(None),
            Err(err) => return Err(err),
        };
        match mxf::open(&file) {
            Ok(mxf) => Ok(mxf.op_atom_track_by_package(file_package_umid, TrackKind::Sound).map(|_| file)),
            Err(mxf::Error::Io(err)) => Err(error(format!("{}: {err}", path.display()))),
            Err(_) => Ok(None),
        }
    }

    /// A verified copy of the recording in the Media Folders, for when the file at `path` could not
    /// be loaded. If that file is the same recording, the copy must hold the same bytes. If it
    /// can't even be read, there is no telling, so no copy is taken. `stop` as in [`Self::find_until`].
    pub(crate) fn find_instead_of(&mut self, identity: &MediaIdentity, path: &Path, stop: &dyn Fn() -> bool) -> Result<(PathBuf, [u8; 32])> {
        if let Some(file) = self.open_recording(identity, path)? {
            self.check_copies(identity, path, || file_digest_until(file, stop), stop)?;
        }
        self.find_until(identity, None, stop)
    }

    /// Where the recording is now: at `path`, or in the Media Folders. No audio is decoded.
    pub(crate) fn peek(&mut self, identity: &MediaIdentity, path: &Path) -> Result<PathBuf> {
        match self.open_recording(identity, path)? {
            Some(file) => {
                // Only hash the hint when there are catalog entries to compare.
                self.check_copies(identity, path, || file_digest(file), &|| false)?;
                Ok(path.to_owned())
            }
            None if self.enabled() => self.find(identity, None).map(|(path, _)| path),
            None => Err(error(format!("{}: not found", path.display()))),
        }
    }

    /// An error when a Media Folder holds other audio under the identity of the file at `path`,
    /// whose digest is `digest`. `stop` as in [`Self::find_until`].
    pub(crate) fn agrees(&mut self, identity: &MediaIdentity, path: &Path, digest: [u8; 32], stop: &dyn Fn() -> bool) -> Result<()> {
        self.check_copies(identity, path, || Ok(digest), stop)
    }

    fn check_copies(
        &mut self,
        identity: &MediaIdentity,
        path: &Path,
        digest: impl FnOnce() -> Result<[u8; 32]>,
        stop: &dyn Fn() -> bool,
    ) -> Result<()> {
        if !self.enabled() {
            return Ok(());
        }
        let candidates = self.candidates(identity, true, stop)?;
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
    fn candidates(&mut self, identity: &MediaIdentity, unverified: bool, stop: &dyn Fn() -> bool) -> Result<Vec<Candidate>> {
        // A saved digest needs only a lookup. Refresh once before trusting new bytes.
        if self.catalog.is_none() || (unverified && !self.scanned) {
            let open = || -> Result<Catalog> {
                let (mut catalog, kept) = open_catalog(self.index.as_deref())?;
                if !kept || unverified {
                    self.settings.validate_search()?;
                    catalog.scan(&self.settings.folders, ScanMode::Incremental, stop).map_err(error)?;
                }
                Ok(catalog)
            };
            self.catalog = Some(open().map_err(|err| err.to_string()));
            self.scanned = unverified || self.index.is_none() || confined();
        }
        let catalog = self.catalog.as_ref().ok_or_else(|| error("media catalog unavailable"))?;
        let catalog = catalog.as_ref().map_err(|err| error(format!("the media catalog can't be read: {err}")))?;
        let candidates = catalog.lookup(key(identity)).map_err(error)?.candidates;
        // A folder removed since the last search is out of it at once.
        let listed = |root: &Path| self.settings.folders.iter().any(|f| f.components().eq(root.components()));
        // What a drive that is away left at its path was searched too, but isn't the Media Folder's.
        // A copy last seen on the drive itself is offline, and stays known.
        let left_behind = |c: &Candidate| c.availability != Availability::Offline && self.settings.drive_away(&c.root);
        let candidates: Vec<_> = candidates.into_iter().filter(|c| listed(&c.root) && c.media.kind == MediaKind::Audio && !left_behind(c)).collect();
        if unverified && let Some(copy) = candidates.iter().find(|c| matches!(c.availability, Availability::Stale | Availability::Unavailable(_))) {
            return Err(error(format!("conflict: {} could not be verified. Scan the Media Folders again", copy.path.display())));
        }
        Ok(candidates)
    }
}

pub(super) fn file_digest(file: super::RegularFile) -> Result<[u8; 32]> {
    file_digest_until(file, &|| false)
}

fn file_digest_until(mut file: super::RegularFile, stop: &dyn Fn() -> bool) -> Result<[u8; 32]> {
    // Positional reads on Windows can move the file cursor.
    std::io::Seek::rewind(&mut file).map_err(error)?;
    let mut hash = blake3::Hasher::new();
    hash.update_reader(Until { file, stop }).map_err(error)?;
    Ok(*hash.finalize().as_bytes())
}

/// A file that can't be read on once `stop` says so.
struct Until<'a> {
    file: super::RegularFile,
    stop: &'a dyn Fn() -> bool,
}

impl std::io::Read for Until<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if (self.stop)() { Err(std::io::Error::other("stopped")) } else { self.file.read(buf) }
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
    /// The file's format, its time stamp at the session's rate, and the format of a new track made
    /// for it.
    pub metadata: (FileFormat, u64, ChannelFormat),
    /// The places where its audio was lost ([`craft_audio::AudioInfo::damaged`]).
    pub damaged: u64,
}

/// Whether a PCM recording of `frames` in `channels` is long enough to be played from disk.
pub(crate) fn plays_from_disk(frames: u64, channels: u16) -> bool {
    frames.saturating_mul(u64::from(channels)) >= super::session::stream_min_samples()
}

/// AAF preflight, in f32 samples. Short recordings are decoded in full.
/// Long ones retain a block cache, one verification block, block hashes and
/// a waveform overview (min, max, power). Allow for vector growth. Keep the
/// original per-file ceiling even when the file can stream.
pub(crate) fn linked_cost(frames: u64, channels: u16) -> Option<u64> {
    frames.checked_mul(u64::from(channels)).filter(|n| *n <= MAX_IMPORT_SAMPLES as u64)?;
    wav_cost(frames, channels)
}

/// [`linked_cost`] of a WAV or AIFF, which has no ceiling of its own: a long one always plays from
/// disk, as after an import of the file itself.
pub(crate) fn wav_cost(frames: u64, channels: u16) -> Option<u64> {
    use soundcraft_mix::{OVERVIEW_FRAMES, STREAM_BLOCK, STREAM_CACHE_BLOCKS};
    let width = u64::from(channels);
    let samples = frames.checked_mul(width)?;
    if !plays_from_disk(frames, channels) {
        return Some(samples);
    }
    let cache = (STREAM_BLOCK * STREAM_CACHE_BLOCKS) as u64 * width;
    let verification = (verified::BLOCK / size_of::<f32>()) as u64;
    let overview = frames.div_ceil(OVERVIEW_FRAMES as u64) * 6 * width;
    // One 32-byte hash per verification block at up to four bytes per PCM sample.
    let hashes = samples.div_ceil(verification) * 2 * (size_of::<blake3::Hash>() / size_of::<f32>()) as u64;
    Some(cache + verification + overview + hashes)
}

/// How a linked file is to be loaded.
#[derive(Clone, Copy)]
pub(crate) struct Want<'a> {
    /// The session's sample rate.
    pub rate: u32,
    /// How a recording at another rate is converted.
    pub quality: SrcQuality,
    /// What may be held of it in memory.
    pub hold: Hold,
    /// Where its overview is kept when it plays from disk; `None` builds it each time.
    pub overviews: Option<&'a super::overviews::Overviews>,
}

impl Want<'_> {
    /// Played from disk when it is long, with nothing kept.
    pub(crate) fn streamed(rate: u32, quality: SrcQuality) -> Self {
        Want { rate, quality, hold: Hold { whole: false, room: MAX_IMPORT_SAMPLES as u64 }, overviews: None }
    }
}

/// Verify and decode from one handle. A linked file always has a digest after import,
/// even when there is no embedded identity to check or look up in the catalog.
pub(crate) fn load(path: &Path, identity: Option<&MediaIdentity>, expected: Option<[u8; 32]>, want: Want<'_>) -> Result<Loaded> {
    file_access::check_read(path).map_err(error)?;
    load_open(super::open_regular(path)?, path, identity, expected, want, How::default())
}

/// [`load`] for a file being imported, giving up (with an error) as soon as `stop` says to: a long
/// file is read twice, for its digest and for its waveform.
pub(crate) fn load_until(path: &Path, rate: u32, quality: SrcQuality, stop: &dyn Fn() -> bool) -> Result<Loaded> {
    file_access::check_read(path).map_err(error)?;
    load_open(super::open_regular(path)?, path, None, None, Want::streamed(rate, quality), How { stop, ..How::default() })
}

/// How [`load_open`] reads a file, beside what is wanted of it.
struct How<'a> {
    /// The sample rate, channels, frames and container checked at AAF preview.
    described: Option<(u32, u16, u64, FileFormat)>,
    /// Asked between blocks: whether to give up.
    stop: &'a dyn Fn() -> bool,
}

impl Default for How<'_> {
    fn default() -> Self {
        How { described: None, stop: &|| false }
    }
}

fn load_open(
    file: super::RegularFile,
    path: &Path,
    identity: Option<&MediaIdentity>,
    expected: Option<[u8; 32]>,
    Want { rate, quality, hold, overviews }: Want<'_>,
    How { described, stop }: How<'_>,
) -> Result<Loaded> {
    let fail = |why: &dyn std::fmt::Display| error(format!("{}: {why}", path.display()));
    let store = overviews.and_then(|o| Some((file.try_clone().ok()?, o.file_of(path))));
    let keep = store.as_ref().map(|(audio, store)| soundcraft_mix::Keep { audio, store });
    let (verified, digest) = verified::Verified::new(file, stop).map_err(|e| fail(&e))?;
    if expected.is_some_and(|d| d != digest) {
        return Err(fail(&"its audio changed since the session was saved"));
    }
    let bytes = Arc::new(verified);
    let streams = |samples: u64| hold.stream_from().is_some_and(|min| samples >= min);
    let (limit, full) = limit_within(hold.room, MAX_IMPORT_SAMPLES, "too large to load");
    let other = "this is a different recording from the one the session used";
    let mut decoded = None;
    let (audio, metadata, damaged) = match identity {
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
            if described.is_some_and(|(_, _, n, _)| n != frames as u64 || rate != sample_rate) {
                return Err(fail(&"recording length or sample rate differs from the AAF"));
            }
            if rate == sample_rate && streams(frames as u64) && frames > 0 {
                // op_atom_track_by_package requires exactly one mono sound track.
                let audio = soundcraft_mix::open_streamed_mono_until(
                    path,
                    rate,
                    frames as u64,
                    move |start, len| {
                        file.read_pcm(&bytes, 0, start, len).map_err(|e| e.to_string())?.pop().ok_or_else(|| "missing mono audio".to_string())
                    },
                    keep,
                    stop,
                )
                .map_err(|e| fail(&e))?;
                return Ok(Loaded { audio, digest, metadata: (FileFormat::Mxf, 0, ChannelFormat::Mono), damaged: 0 });
            }
            if frames == 0 {
                return Err(fail(&"no audio"));
            }
            if frames.saturating_mul(usize::try_from(sound.channels).unwrap_or(usize::MAX)) > limit {
                return Err(fail(&full));
            }
            let channels = file.read_pcm(&bytes, 0, 0, frames).map_err(|e| fail(&e))?;
            let format = super::import::new_track_format(channels.len());
            (craft_audio::AudioBuffer { sample_rate, channels }, (FileFormat::Mxf, 0, format), 0)
        }
        Some(MediaIdentity::BroadcastWave(_)) | None => {
            // The decoder reports both AIFF and AIFF-C as Aiff. Check the same verified
            // bytes that will feed playback before accepting a replacement for a plain AIFF.
            if matches!(described, Some((.., FileFormat::Aiff))) {
                let mut header = [0; 12];
                craft_audio::ByteSource::read_at(bytes.as_ref(), 0, &mut header).map_err(|e| fail(&e))?;
                if !crate::aaf::is_pcm_aiff(&header) {
                    return Err(fail(&"media changed since analysis"));
                }
            }
            let ext = path.extension().and_then(std::ffi::OsStr::to_str).map(str::to_ascii_lowercase);
            let mut dec = craft_audio::Decoder::open(bytes.clone(), ext.as_deref(), &Default::default()).map_err(|e| fail(&e))?;
            let info = dec.info().clone();
            // An import counts a long recording at the session's rate as playing from disk, never as
            // held whole.
            let streamable = info.channels <= soundcraft_mix::MAX_STREAM_CHANNELS
                && dec.length_known()
                && matches!(info.container, craft_audio::Container::Wav | craft_audio::Container::Aiff)
                && info.codec == craft_audio::CodecId::Pcm;
            // Checked before any audio is decoded, as above.
            if described.is_some_and(|d| !streamable || d != (info.sample_rate, info.channels, info.frames, FileFormat::of(&info))) {
                return Err(fail(&"media changed since analysis"));
            }
            if let Some(MediaIdentity::BroadcastWave(id)) = identity
                && info.bwf.as_ref().and_then(|b| b.umid.as_deref()) != Some(id)
            {
                return Err(fail(&other));
            }
            let metadata = super::import::metadata(&info, rate);
            let samples = info.frames.saturating_mul(u64::from(info.channels));
            if streamable && streams(samples) && info.sample_rate == rate {
                let audio = soundcraft_mix::open_streamed_audio(path, rate, 0, bytes, ext, dec, soundcraft_mix::Scan { stop, keep, recorded: None })
                    .map_err(|e| fail(&e))?
                    .ok_or_else(|| fail(&"cannot stream recording"))?;
                return Ok(Loaded { audio, digest, metadata, damaged: 0 });
            }
            let mut audio = craft_audio::AudioBuffer { sample_rate: info.sample_rate, channels: vec![Vec::new(); usize::from(info.channels)] };
            while let Some(block) = dec.next_block().map_err(|e| fail(&e))? {
                if stop() {
                    return Err(fail(&"stopped"));
                }
                if block.num_channels() != audio.num_channels() {
                    return Err(fail(&"invalid channel count"));
                }
                if audio.frames().saturating_add(block.frames()).saturating_mul(audio.channels.len()) > limit {
                    return Err(fail(&full));
                }
                for (out, samples) in audio.channels.iter_mut().zip(block.channels) {
                    out.try_reserve(samples.len()).map_err(|_| fail(&"not enough memory"))?;
                    out.extend(samples);
                }
            }
            let damaged = dec.info().damaged;
            decoded = Some(info);
            (audio, metadata, damaged)
        }
    };
    let audio = at_rate(audio, rate, quality, limit).map_err(|e| fail(&e.message(full)))?;
    if audio.frames() == 0 {
        return Err(fail(&"no audio"));
    }
    let audio = Arc::new(SourceAudio::new(audio));
    if let Some(info) = decoded {
        super::in_memory::note(&audio, &info, rate);
    }
    Ok(Loaded { audio, digest, metadata, damaged })
}

/// [`load`] for a source of a session at `rate`: the recording must be as long and wide as the
/// one the session used.
pub(crate) fn load_source(src: &Source, path: &Path, want: Want<'_>) -> Result<Loaded> {
    let loaded = load(path, src.media_identity.as_ref(), src.reference.digest, want)?;
    check_source(src, path, want.rate, loaded)
}

/// Verify a linked WAV or AIFF against the original file description before decoding.
/// A recording at another rate than the session's is read whole and converted.
pub(crate) fn load_described(
    src: &Source,
    path: &Path,
    (rate, quality): (u32, SrcQuality),
    described: (u32, u16, u64),
    stop: &dyn Fn() -> bool,
) -> Result<Loaded> {
    file_access::check_read(path).map_err(error)?;
    let (sample_rate, channels, frames) = described;
    let how = How { described: Some((sample_rate, channels, frames, src.format)), stop };
    let loaded = load_open(super::open_regular(path)?, path, None, None, Want::streamed(rate, quality), how)?;
    check_source(src, path, rate, loaded)
}

fn check_source(src: &Source, path: &Path, rate: u32, loaded: Loaded) -> Result<Loaded> {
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
    session_path: Option<PathBuf>,
    settings: Settings,
    index: Option<PathBuf>,
    rate: u32,
    quality: SrcQuality,
    held: DecodedAudioUse,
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
            return Err(error("turn on the Media Catalog in Settings first"));
        }
        e.media_catalog.validate_search()?;
        let s = e.session();
        let missing = s.sources.iter().filter(|src| src.media_identity.is_some() && !s.pool.contains(src.id)).cloned().collect();
        // apply() also restores audio in saved and historical sessions. Undo can bring a
        // cleared Sampler back, and the instrument needs the full buffer (as a Convolution Reverb does of
        // its response); so can a cancelled drag, with the history it puts back.
        let samples = std::iter::once(s).chain(e.kept_docs()).flat_map(|doc| doc.tracks.iter()).flat_map(crate::plugin_sources).collect();
        Ok(Self {
            session_path: e.path.as_deref().map(PathBuf::from),
            settings: e.media_catalog.clone(),
            index: e.catalog_index.clone(),
            rate: s.sample_rate.hz(),
            quality: e.src_quality(),
            held: DecodedAudioUse::from_session(s),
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
        // Every Media Folder is given, also one whose drive is away: the catalog forgets the others.
        let report = catalog.scan(&self.settings.folders, ScanMode::Incremental, &mut cancelled).map_err(error)?;
        let mut files = catalog.inventory().map_err(error)?;
        let mut offline = report.offline_roots;
        // These were searched as they are now: what was found is what the drive left behind.
        let away: Vec<_> = self.settings.folders.iter().filter(|f| self.settings.drive_away(f) && !offline.contains(f)).cloned().collect();
        files.retain(|(_, path, _)| !self.settings.folder_of(path).is_some_and(|f| away.contains(f)));
        offline.extend(away);
        let files = files.into_iter().map(|(_, path, m)| MediaFile { path, audio: m.kind == MediaKind::Audio, codec: m.codec }).collect();
        let mut finder = Finder {
            settings: self.settings,
            index: self.index,
            catalog: Some(Ok(catalog)),
            scanned: true,
            import_root: None,
            quality: self.quality,
        };
        let mut found = Vec::new();
        let mut held = self.held;
        let mut cache = HashMap::new();
        for src in self.missing {
            if cancelled() {
                return Err(error(craft_media_catalog::Error::Cancelled));
            }
            let Some(identity) = &src.media_identity else { continue };
            // The lookup and decode depend on the package and observed track, and unverified MXFs also depend on the original AAF hint.
            let recording = match identity {
                MediaIdentity::BroadcastWave(id) => (Some(id.identifier), id.source_pack, None),
                MediaIdentity::Mxf { file_package_umid, mxf_track_id, .. } => (None, *file_package_umid, *mxf_track_id),
            };
            let whole = self.samples.contains(&src.id);
            let unverified_mxf = src.reference.digest.is_none() && matches!(identity, MediaIdentity::Mxf { .. });
            let hint = unverified_mxf.then(|| src.path.clone());
            let key = (recording, hint, src.reference.digest, src.sample_rate, src.frames, src.channels, whole);
            let loaded = cache
                .entry(key)
                .or_insert_with(|| {
                    // Resolve saved hints just like session open, including absolute paths.
                    let saved = if unverified_mxf {
                        match self.session_path.as_deref() {
                            Some(session) => super::stored_path(&src.path, session).ok(),
                            None => craft_docpath::resolve_absolute(&src.path, None).ok(),
                        }
                    } else {
                        None
                    };
                    finder
                        .find_saved(identity, src.reference.digest, saved.as_deref())
                        .and_then(|(path, digest)| {
                            finder
                                .load_candidate(
                                    &src,
                                    &path,
                                    Some(digest),
                                    Want { rate: self.rate, quality: self.quality, hold: Hold { whole, room: held.remaining() }, overviews: None },
                                )
                                .map(|l| (path, l.digest, l.audio))
                        })
                        .map_err(|err| err.to_string())
                })
                .clone();
            if let Ok((_, _, audio)) = &loaded {
                held.charge_source(audio);
            }
            found.push((src, loaded));
        }
        Ok(Refreshed {
            files,
            rejected: report.rejected.into_iter().map(|(p, why)| format!("{}: {why}", p.display())).collect(),
            offline,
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
                        && (src.reference.digest.is_some() || now.path == src.path)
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

#[cfg(test)]
mod tests {
    use super::*;
    use craft_media::mxf::{OpAtomPcm, PackageIds, write_opatom_pcm};

    #[test]
    fn opened_file_must_match_the_selected_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inside");
        std::fs::write(&path, b"selected").unwrap();
        let other = tempfile::NamedTempFile::new().unwrap();
        let finder = Finder::for_import(&Engine::default(), dir.path());
        assert!(finder.open_candidate(&path).is_ok());
        assert!(finder.check_opened(&path, other.as_file()).is_err());
    }

    #[test]
    fn a_path_that_may_not_be_read_is_not_taken_for_a_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let (inside, outside) = (dir.path().join("inside"), dir.path().join("outside"));
        std::fs::create_dir(&inside).unwrap();
        std::fs::create_dir(&outside).unwrap();
        let roots = file_access::AutomationRoots::new(&[&inside], &[]).unwrap();
        let identity = MediaIdentity::Mxf { file_package_umid: [1; 32], aaf_source_slot: None, mxf_track_id: None, material_package_umid: None };
        let finder = Finder::new(&Engine::default());
        file_access::confine(roots.as_ref(), || {
            assert!(finder.open_recording(&identity, &outside.join("take.mxf")).is_err());
            assert!(finder.open_recording(&identity, &inside.join("take.mxf")).unwrap().is_none());
            assert!(finder.open_recording(&identity, Path::new("")).unwrap().is_none());
        });
    }

    #[test]
    fn linked_cost_switches_with_the_mxf_reader() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("threshold.mxf");
        let ids = PackageIds::from_seed("threshold", "Dialogue");
        let opts = OpAtomPcm { sample_rate: 48_000, bits: 24, channels: 1, edit_rate: None, ids, timecode: None };
        let threshold = super::super::session::stream_min_samples();
        for frames in [threshold - 1, threshold, threshold + 1] {
            std::fs::write(&path, write_opatom_pcm(&opts, &vec![10_000; frames as usize]).unwrap()).unwrap();
            let mut e = Engine::default();
            e.execute("media.configure", &json!({"enabled":true,"folders":[dir.path()]})).unwrap();
            e.execute("file.import_audio", &json!({"path":path,"link":true})).unwrap();
            let src = e.session().sources.last().unwrap();
            let finder = Finder::for_import(&e, dir.path());
            let loaded = finder.load_aaf(src, &path, None, 48_000, &|| false).unwrap();
            assert_eq!(soundcraft_mix::streamed(&loaded.audio).is_some(), frames >= threshold);
            assert_eq!(linked_cost(frames, 1).unwrap() < frames, frames >= threshold);
        }
    }

    /// Three hours of stereo at 96 kHz: over 4 GiB as a file, and little to hold.
    #[test]
    fn a_wav_that_plays_from_disk_may_be_longer_than_one_read_whole() {
        let frames = 3 * 3600 * 96_000;
        assert!(frames * 2 > MAX_IMPORT_SAMPLES as u64);
        assert!(wav_cost(frames, 2).unwrap() < frames * 2 / 20);
        assert_eq!(linked_cost(frames, 2), None);
        assert_eq!(wav_cost(1 << 24, 2), linked_cost(1 << 24, 2));
        assert_eq!(wav_cost(u64::MAX, 2), None);
    }

    #[test]
    fn a_streamed_aiff_cannot_be_swapped_for_a_wav_or_aiff_c_after_preview() {
        use craft_audio::{AudioBuffer, BitDepth, EncodeFormat, EncodeOptions};
        let _long = crate::io::StreamThreshold::set(1);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Take.aif");
        let mut s = Session::default();
        let audio = AudioBuffer::new(48_000, 1, 1000);
        let id = crate::io::add_source(&mut s, "Take", audio.clone(), None, FileFormat::Aiff);
        let src = s.source(id).unwrap();
        for (format, depth) in [(EncodeFormat::Wav, BitDepth::Int16), (EncodeFormat::Aiff, BitDepth::Float32)] {
            let bytes = craft_audio::encode(&audio, &EncodeOptions::new(format).with_bit_depth(depth)).unwrap();
            std::fs::write(&path, bytes).unwrap();
            // Both replacements are playable and have the expected rate, channel count and length.
            let want = (48_000, SrcQuality::Better);
            assert!(load(&path, None, None, Want::streamed(want.0, want.1)).is_ok());
            let loaded = load_described(src, &path, want, (48_000, 1, 1000), &|| false);
            assert!(loaded.is_err_and(|e| e.to_string().contains("media changed since analysis")), "{format:?} {depth:?}");
        }
    }

    /// Audio in another container isn't what an AAF import looked at, whatever the file's name says and
    /// however well the rest matches: it's refused before it's decoded.
    #[test]
    fn a_wav_of_an_import_must_be_a_wav_inside() {
        let _long = crate::io::StreamThreshold::set(1);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Take.wav");
        let pcm = vec![1; 2000];
        let mut wav = craft_audio::pcm_wav_header(2000, 1, 48_000, 16);
        wav.extend(&pcm);
        let mut caf = b"caff\0\x01\0\0desc\0\0\0\0\0\0\0\x20".to_vec();
        caf.extend(48_000f64.to_be_bytes());
        caf.extend(b"lpcm");
        // Flags, bytes and frames per packet, channels, bits.
        caf.extend([0u32, 2, 1, 1, 16].into_iter().flat_map(u32::to_be_bytes));
        caf.extend(b"data\0\0\0\0\0\0\x07\xd4\0\0\0\0");
        caf.extend(&pcm);
        let mut s = soundcraft_model::Session::default();
        let id = crate::io::add_source(&mut s, "Take", craft_audio::AudioBuffer::new(48_000, 1, 1000), None, FileFormat::Wav);
        let src = s.source(id).unwrap();
        for (bytes, ok) in [(wav, true), (caf, false)] {
            std::fs::write(&path, bytes).unwrap();
            assert!(load(&path, None, None, Want::streamed(48_000, SrcQuality::Better)).is_ok(), "both are readable audio");
            assert_eq!(load_described(src, &path, (48_000, SrcQuality::Better), (48_000, 1, 1000), &|| false).is_ok(), ok);
        }
    }

    /// Stop ends an import's search of the Media Folders, and the pass over a long recording that draws its waveform.
    #[test]
    fn stopping_an_import_ends_its_search_and_its_overview() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dialogue.mxf");
        let ids = PackageIds::from_seed("take", "Dialogue");
        let opts = OpAtomPcm { sample_rate: 48_000, bits: 24, channels: 1, edit_rate: None, ids, timecode: None };
        std::fs::write(&path, write_opatom_pcm(&opts, &[100_000; 200_000]).unwrap()).unwrap();
        let mut e = Engine::default();
        e.execute("media.configure", &json!({"enabled":true,"folders":[dir.path()]})).unwrap();
        e.execute("file.import_audio", &json!({"path":path,"link":true})).unwrap();
        let mut src = e.session().sources.last().unwrap().clone();
        src.reference.digest = None;
        let identity = src.media_identity.as_ref().unwrap();
        let away = dir.path().join("away.mxf");
        assert!(Finder::for_import(&e, dir.path()).find_instead_of(identity, &away, &|| true).is_err());
        assert!(Finder::for_import(&e, dir.path()).agrees(identity, &path, [0; 32], &|| true).unwrap_err().to_string().contains("ancel"));
        assert_eq!(Finder::for_import(&e, dir.path()).find_instead_of(identity, &away, &|| false).unwrap().0, path);

        // How often it asks, and whether it loaded, when told to stop at the `at`th time.
        let load = |at: usize| {
            let asked = std::cell::Cell::new(0);
            let stop = || asked.replace(asked.get() + 1) + 1 >= at;
            let loaded = Finder::for_import(&e, dir.path()).load_aaf(&src, &path, None, 48_000, &stop).is_ok();
            (asked.get(), loaded)
        };
        let (verifying, loaded) = load(usize::MAX);
        assert!(loaded);
        let _streams = crate::io::session::StreamThreshold::set(1);
        let (asked, loaded) = load(usize::MAX);
        assert!(loaded && asked > verifying, "asked {verifying} times to verify it, {asked} with the overview");
        assert!(!load(verifying + 1).1);
    }

    #[test]
    fn changed_audio_after_catalog_selection_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dialogue.mxf");
        let ids = PackageIds::from_seed("take", "Dialogue");
        let opts = OpAtomPcm { sample_rate: 48_000, bits: 24, channels: 1, edit_rate: None, ids, timecode: None };
        let write = |level| std::fs::write(&path, write_opatom_pcm(&opts, &[level; 4096]).unwrap()).unwrap();
        write(100_000);
        let mut e = Engine::default();
        e.execute("media.configure", &json!({"enabled":true,"folders":[dir.path()]})).unwrap();
        e.execute("file.import_audio", &json!({"path":path,"link":true})).unwrap();
        let mut src = e.session().sources.last().unwrap().clone();
        src.reference.digest = None;
        let mut finder = Finder::for_import(&e, dir.path());
        let copy = dir.path().join("copy.mxf");
        std::fs::copy(&path, &copy).unwrap();
        let (selected, digest) = finder.find(src.media_identity.as_ref().unwrap(), None).unwrap();
        let identity = src.media_identity.as_ref().unwrap();
        finder.agrees(identity, &copy, digest, &|| false).unwrap();
        std::fs::write(&selected, write_opatom_pcm(&opts, &[-100_000; 4096]).unwrap()).unwrap();
        let direct = if selected.ends_with("copy.mxf") { &path } else { &copy };
        assert!(finder.agrees(identity, direct, digest, &|| false).is_err());
        assert!(finder.find(identity, None).is_err());
        let err = finder.load_candidate(&src, &selected, Some(digest), Want::streamed(48_000, SrcQuality::Better)).err().unwrap();
        assert!(err.to_string().contains("audio changed"), "{err}");
    }
}
