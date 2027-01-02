//! Import, export, save/load, rendering helpers (bounce, consolidate, commit) and analysis.

use crate::{Engine, EngineError, Result};
use craft_audio::{AudioBuffer, BitDepth, EncodeOptions};
use serde_json::{Value, json};
use soundcraft_model::FileFormat;
use soundcraft_model::{BusId, ChannelFormat, Clip, ClipContent, ClipId, Session, Source, SourceAudio, SourceId, TrackId, TrackKind};
use soundcraft_time::{Range, SampleRate, Samples};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

mod aaf_export;
mod aaf_output {
    use super::{write_new_file, written_path};
    use crate::{EngineError, Result};
    #[cfg(unix)]
    use std::path::Path;
    use std::path::PathBuf;

    fn bad(message: impl Into<String>) -> EngineError {
        EngineError::Io(message.into())
    }

    pub(super) struct Destination {
        pub(super) path: PathBuf,
        #[cfg(unix)]
        original: Option<(same_file::Handle, super::AafStamp)>,
        /// Who may read the export: the AAF and every file it links to get this.
        #[cfg(unix)]
        pub(super) access: Access,
    }

    /// The access policy of one export: the AAF and its linked audio files share it, so the audio
    /// is never more or less readable than the AAF that names it. A new export is private, like
    /// any new file [`super::write_new_file`] makes. A replacement keeps the replaced AAF's
    /// permission bits (it was perhaps shared on purpose), and its owner group, which
    /// [`destination`] has already checked a new file in that folder gets.
    #[cfg(unix)]
    #[derive(Clone, Copy)]
    pub(super) struct Access {
        mode: u32,
        gid: Option<u32>,
    }

    #[cfg(unix)]
    impl Access {
        fn new_export() -> Self {
            Self { mode: super::PRIVATE_FILE_MODE, gid: None }
        }

        fn of(meta: &std::fs::Metadata) -> Self {
            use std::os::unix::fs::MetadataExt;
            Self { mode: meta.mode() & 0o777, gid: Some(meta.gid()) }
        }

        /// Give a file this export has just created, before anything is written to it, the
        /// export's permission bits, whatever the umask, and the AAF's group. A file that cannot
        /// have that group is refused: with another group, the same bits would let in other people.
        pub(super) fn apply_to_file(self, file: &std::fs::File) -> std::io::Result<()> {
            use std::os::unix::fs::PermissionsExt;
            self.give_group(file)?;
            file.set_permissions(std::fs::Permissions::from_mode(self.mode))
        }

        /// The mode of the audio folder an export makes: whoever may read the files may also list
        /// and enter it. Only the owner may add or remove files there, as a group or anyone allowed
        /// to write the AAF still may not replace the audio it links.
        pub(super) fn dir_mode(self) -> u32 {
            let read = self.mode & 0o044;
            0o700 | read | (read >> 2)
        }

        /// Whether the existing folder `dir` keeps out some of the people the AAF lets in: they
        /// need to pass through it (not to list it) to open the files the AAF names. A member of
        /// the folder's group gets its group bits only, even when everyone else gets more.
        pub(super) fn dir_admits_fewer(self, dir: &Path) -> bool {
            use std::os::unix::fs::MetadataExt;
            std::fs::metadata(dir).is_ok_and(|meta| {
                let (wanted, granted) = (self.dir_mode(), meta.mode());
                let others = granted & 0o001 != 0;
                let group = if self.gid.is_none_or(|gid| gid == meta.gid()) { granted & 0o010 != 0 } else { others };
                (wanted & 0o010 != 0 && !group) || (wanted & 0o001 != 0 && !others)
            })
        }

        /// Settle the audio folder this export has just made with [`Self::dir_mode`] (which the
        /// umask may have narrowed) and the AAF's group. It is changed through a handle that is
        /// checked to be the entry at `dir`, so a link or a pipe put in its place is never
        /// followed or waited on.
        pub(super) fn apply_to_dir(self, dir: &Path) -> std::io::Result<()> {
            use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
            let entry = std::fs::symlink_metadata(dir)?;
            let folder = std::fs::OpenOptions::new().read(true).custom_flags(super::O_NONBLOCK).open(dir)?;
            let opened = folder.metadata()?;
            if !entry.is_dir() || !opened.is_dir() || (entry.dev(), entry.ino()) != (opened.dev(), opened.ino()) {
                return Err(std::io::Error::other("the audio folder changed while it was being made"));
            }
            self.give_group(&folder)?;
            if opened.mode() & 0o777 != self.dir_mode() {
                folder.set_permissions(std::fs::Permissions::from_mode(self.dir_mode()))?;
            }
            Ok(())
        }

        fn give_group(self, file: &std::fs::File) -> std::io::Result<()> {
            use std::os::unix::fs::MetadataExt;
            if let Some(gid) = self.gid
                && file.metadata()?.gid() != gid
                && std::os::unix::fs::fchown(file, None, Some(gid)).is_err()
            {
                return Err(std::io::Error::other("cannot give it the AAF's group; choose another export folder"));
            }
            Ok(())
        }

        /// The access list a new file with this access gets in `folder` (the AAF's), which every
        /// linked audio file must have too: a folder's inherited list must not let in, or keep
        /// out, anyone the AAF does not.
        pub(super) fn expected_acl(self, folder: &Path) -> std::io::Result<Acl> {
            let folder = if folder.as_os_str().is_empty() { Path::new(".") } else { folder };
            let probe = tempfile::NamedTempFile::new_in(folder)?;
            self.apply_to_file(probe.as_file())?;
            acl_of(probe.as_file(), probe.path())
        }
    }

    /// A file's access control list, where this platform's can be read.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub(super) type Acl = Option<Vec<u8>>;
    #[cfg(any(target_os = "macos", target_os = "freebsd"))]
    pub(super) type Acl = Option<Vec<exacl::AclEntry>>;
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "android", target_os = "macos", target_os = "freebsd"))))]
    pub(super) type Acl = ();

    #[cfg(unix)]
    pub(super) fn acl_of(file: &std::fs::File, path: &Path) -> std::io::Result<Acl> {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            let _ = path;
            let name = "system.posix_acl_access";
            let size = match rustix::fs::fgetxattr(file, name, &mut [0u8; 0][..]) {
                Err(rustix::io::Errno::NODATA | rustix::io::Errno::OPNOTSUPP) => return Ok(None),
                Err(e) => return Err(e.into()),
                Ok(size) => size,
            };
            let mut buf = vec![0u8; size];
            let len = rustix::fs::fgetxattr(file, name, &mut buf[..])?;
            buf.truncate(len);
            Ok(Some(buf))
        }
        #[cfg(target_os = "macos")]
        {
            let _ = file;
            exacl::getfacl(path, None).map(Some)
        }
        #[cfg(target_os = "freebsd")]
        {
            let _ = file;
            match exacl::getfacl(path, exacl::AclOption::ACCESS_ACL) {
                Ok(entries) => Ok(Some(entries)),
                Err(e) if e.kind() == std::io::ErrorKind::Unsupported => Ok(None),
                Err(e) => Err(e),
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos", target_os = "freebsd")))]
        {
            let _ = (file, path);
            Ok(())
        }
    }

    // Resolve a link once, before writing any WAVs. A later retarget must not redirect the AAF.
    pub(super) fn destination(path: &str, replace: bool) -> Result<Destination> {
        crate::file_access::check_write(path).map_err(EngineError::Io)?;
        // `written_path` checks the path it resolves; the path as named was checked above.
        let path = if replace && !cfg!(target_arch = "wasm32") { written_path(path)? } else { PathBuf::from(path) };
        // Windows has no lock that keeps another export out between the unchanged check and the
        // swap, so one export could silently replace another's file. Until it has one, only new
        // files are written there. Checked before any audio file is written.
        #[cfg(windows)]
        if replace && path.try_exists().map_err(|e| bad(e.to_string()))? {
            return Err(bad(format!("{}: replacing an existing AAF is not available on Windows yet; choose a new file name", path.display())));
        }
        #[cfg(unix)]
        let original = if replace && path.try_exists().map_err(|e| bad(e.to_string()))? {
            if !std::fs::symlink_metadata(&path).map_err(|e| bad(e.to_string()))?.is_file() {
                return Err(bad(format!("{}: not a regular file", path.display())));
            }
            let file = std::fs::OpenOptions::new().write(true).open(&path).map_err(|e| bad(format!("{}: {e}", path.display())))?;
            // Serialize cooperating exporters from version capture through publication.
            // A waiter must reopen the path after a rename, never reuse the old inode.
            file.try_lock().map_err(|e| bad(format!("{}: cannot lock AAF for replacement ({e})", path.display())))?;
            // Refuse a target that cannot be replaced now, not after a long export has been written.
            check_replaceable(&path, &file).map_err(|e| bad(format!("{}: {e}", path.display())))?;
            let stamp = super::AafStamp::new(&file)?;
            let access = Access::of(&file.metadata().map_err(|e| bad(e.to_string()))?);
            Some((same_file::Handle::from_file(file).map_err(|e| bad(e.to_string()))?, stamp, access))
        } else {
            None
        };
        #[cfg(unix)]
        let (original, access) = match original {
            Some((handle, stamp, access)) => (Some((handle, stamp)), access),
            None => (None, Access::new_export()),
        };
        Ok(Destination {
            path,
            #[cfg(unix)]
            original,
            #[cfg(unix)]
            access,
        })
    }

    pub(super) fn publish(destination: Destination, bytes: &[u8]) -> Result<()> {
        let target = &destination.path;
        #[cfg(unix)]
        if let Some((original, stamp)) = destination.original {
            use std::io::Write;
            crate::file_access::check_write(target).map_err(EngineError::Io)?;
            return stage_replacement(target, original, stamp, destination.access, |file| file.write_all(bytes))
                .map_err(|e| bad(format!("{}: {e}", target.display())));
        }
        // Exclusive creation also protects a destination that appeared during encoding.
        let path = target.to_str().ok_or_else(|| bad("the AAF path is not valid Unicode"))?;
        // The export's access, as its audio files got it, whatever the umask.
        #[cfg(unix)]
        let prepare = |file: &std::fs::File| destination.access.apply_to_file(file);
        #[cfg(not(unix))]
        let prepare = |_: &std::fs::File| Ok(());
        write_new_file(path, bytes, prepare)
    }

    // The checks that do not depend on the new bytes, run before any audio is written: the same
    // ones `stage_replacement` makes, with a probe file in the folder standing in for its stage.
    #[cfg(unix)]
    fn check_replaceable(target: &Path, original: &std::fs::File) -> std::io::Result<()> {
        use std::io::{Error, ErrorKind};
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::symlink_metadata(target)?;
        if !meta.is_file() {
            return Err(Error::other("not a regular file"));
        }
        if meta.permissions().readonly() {
            return Err(ErrorKind::PermissionDenied.into());
        }
        if original.metadata()?.nlink() > 1 {
            return Err(super::hard_link_export_error());
        }
        let dir = target.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let probe = tempfile::NamedTempFile::new_in(dir)?;
        // FreeBSD reports the mode bits as ACL entries too: give the probe the target's mode
        // first, as the stage gets before its final check, so only a real difference refuses.
        #[cfg(target_os = "freebsd")]
        {
            use std::os::unix::fs::PermissionsExt;
            probe.as_file().set_permissions(std::fs::Permissions::from_mode(meta.mode() & 0o777))?;
        }
        check_acl(target, probe.path())?;
        check_owner(&meta, probe.as_file())
    }

    #[cfg(unix)]
    fn check_owner(original: &std::fs::Metadata, staged: &std::fs::File) -> std::io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let new = staged.metadata()?;
        if (original.uid(), original.gid()) != (new.uid(), new.gid()) {
            return Err(std::io::Error::other("cannot preserve AAF ownership; choose a new export path"));
        }
        Ok(())
    }

    #[cfg(unix)]
    fn stage_replacement(
        target: &Path,
        original: same_file::Handle,
        stamp: super::AafStamp,
        access: Access,
        write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        use std::io::{Error, ErrorKind};
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::symlink_metadata(target)?;
        if !meta.is_file() {
            return Err(Error::other("not a regular file"));
        }
        // The linked audio already has the access the AAF had when the export began. An AAF whose
        // permissions have changed since would no longer match its audio.
        if (meta.mode() & 0o777, Some(meta.gid())) != (access.mode, access.gid) {
            return Err(Error::other("AAF changed during export; choose a new path or try again"));
        }
        if meta.permissions().readonly() {
            return Err(ErrorKind::PermissionDenied.into());
        }
        if original.as_file().metadata()?.nlink() > 1 {
            return Err(super::hard_link_export_error());
        }
        let dir = target.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let mut staged = tempfile::NamedTempFile::new_in(dir)?;
        #[cfg(all(unix, not(target_os = "freebsd")))]
        check_acl(target, staged.path())?;
        write(staged.as_file_mut())?;
        check_owner(&meta, staged.as_file())?;
        access.apply_to_file(staged.as_file())?;
        craft_atomic::sync_file(staged.as_file())?;
        let current = std::fs::symlink_metadata(target)?;
        if !current.is_file()
            || current.permissions() != meta.permissions()
            || (current.mode() & 0o777, Some(current.gid())) != (access.mode, access.gid)
            || same_file::Handle::from_path(target)? != original
            || stamp.check_unchanged().is_err()
        {
            return Err(Error::other("AAF changed during export; choose a new path or try again"));
        }
        check_acl(target, staged.path())?;
        staged.persist(target).map_err(|e| e.error)?;
        Ok(())
    }

    // FreeBSD can return a nonempty ACL even for ordinary mode bits. Compare the
    // ordered entries after setting the mode, without copying or discarding access rules.
    #[cfg(target_os = "freebsd")]
    fn check_acl(target: &Path, stage: &Path) -> std::io::Result<()> {
        let read = |path: &Path| match exacl::getfacl(path, exacl::AclOption::ACCESS_ACL) {
            Ok(entries) => Ok(Some(entries)),
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => Ok(None),
            Err(e) => Err(e),
        };
        if read(target)? != read(stage)? {
            return Err(std::io::Error::other("cannot preserve AAF access control list; choose a new export path"));
        }
        Ok(())
    }

    // Mode bits cannot represent a named user, deny entry or inherited ACL.
    // Refuse both an existing ACL and one inherited by the temporary file.
    #[cfg(all(unix, not(target_os = "freebsd")))]
    fn check_acl(target: &Path, stage: &Path) -> std::io::Result<()> {
        for path in [target, stage] {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            let plain = match rustix::fs::getxattr_query(path, "system.posix_acl_access") {
                Err(rustix::io::Errno::NODATA | rustix::io::Errno::OPNOTSUPP) => true,
                Err(e) => return Err(e.into()),
                Ok(_) => false,
            };
            #[cfg(target_os = "macos")]
            let plain = exacl::getfacl(path, None)?.is_empty();
            #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos")))]
            let plain = {
                let _ = path;
                false
            };
            if !plain {
                return Err(std::io::Error::other("cannot preserve AAF access control list; choose a new export path"));
            }
        }
        Ok(())
    }

    #[cfg(all(test, unix))]
    mod tests {
        use super::*;
        use std::io::Write;

        #[test]
        fn aaf_export_two_writers_cannot_commit_the_same_version() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("mix.aaf");
            std::fs::write(&path, b"old").unwrap();
            let name = path.to_str().unwrap();
            let first = destination(name, true).unwrap();
            assert!(destination(name, true).is_err());
            publish(first, b"first").unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"first");
            publish(destination(name, true).unwrap(), b"second").unwrap();
            assert_eq!(std::fs::read(path).unwrap(), b"second");
        }

        #[test]
        fn aaf_export_partial_write_keeps_previous_file_and_removes_stage() {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("old.aaf");
            std::fs::write(&target, b"good").unwrap();
            let dest = destination(target.to_str().unwrap(), true).unwrap();
            let (original, stamp) = dest.original.unwrap();
            let err = stage_replacement(&target, original, stamp, dest.access, |file| {
                file.write_all(b"partial")?;
                Err(std::io::Error::other("simulated full disk"))
            })
            .unwrap_err();
            assert_eq!(err.to_string(), "simulated full disk");
            assert_eq!(std::fs::read(&target).unwrap(), b"good");
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        }

        #[test]
        fn aaf_export_does_not_overwrite_an_intervening_save() {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("project.aaf");
            std::fs::write(&file, b"old").unwrap();
            let dest = destination(file.to_str().unwrap(), true).unwrap();
            std::fs::write(&file, b"later edit").unwrap();
            assert!(publish(dest, b"export").is_err());
            assert_eq!(std::fs::read(&file).unwrap(), b"later edit");
        }

        #[test]
        fn aaf_export_refuses_an_aaf_whose_access_changed_after_its_audio_was_written() {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("mix.aaf");
            std::fs::write(&file, b"old").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
            let dest = destination(file.to_str().unwrap(), true).unwrap();
            // Linked audio would have been given 0600 by now; a shared AAF would not match it.
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(publish(dest, b"export").is_err());
            assert_eq!(std::fs::read(&file).unwrap(), b"old");
        }

        #[test]
        fn aaf_export_retargeted_link_does_not_redirect_publication() {
            use std::os::unix::fs::symlink;
            let dir = tempfile::tempdir().unwrap();
            let first = dir.path().join("first.aaf");
            let second = dir.path().join("second.aaf");
            let link = dir.path().join("link.aaf");
            std::fs::write(&first, b"old").unwrap();
            std::fs::write(&second, b"other").unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&first, std::fs::Permissions::from_mode(0o640)).unwrap();
            symlink(&first, &link).unwrap();
            let resolved = destination(link.to_str().unwrap(), true).unwrap();
            std::fs::remove_file(&link).unwrap();
            symlink(&second, &link).unwrap();
            publish(resolved, b"updated").unwrap();
            assert_eq!(std::fs::metadata(&first).unwrap().permissions().mode() & 0o777, 0o640);
            assert_eq!(std::fs::read(first).unwrap(), b"updated");
            assert_eq!(std::fs::read(link).unwrap(), b"other");
        }

        #[cfg(any(target_os = "linux", target_os = "macos"))]
        #[test]
        fn aaf_export_refuses_to_drop_access_acl() {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("restricted.aaf");
            std::fs::write(&file, b"old").unwrap();
            #[cfg(target_os = "macos")]
            exacl::setfacl(&[&file], &[exacl::AclEntry::deny_user("nobody", exacl::Perm::READ, None)], None).unwrap();
            #[cfg(target_os = "linux")]
            {
                // Linux POSIX ACL xattr v2: owner rw, named user r, group none, mask r, other none.
                let mut acl = 2u32.to_le_bytes().to_vec();
                for (tag, perm, id) in [(1u16, 6u16, u32::MAX), (2, 4, 65534), (4, 0, u32::MAX), (16, 4, u32::MAX), (32, 0, u32::MAX)] {
                    acl.extend(tag.to_le_bytes());
                    acl.extend(perm.to_le_bytes());
                    acl.extend(id.to_le_bytes());
                }
                rustix::fs::setxattr(&file, "system.posix_acl_access", &acl, rustix::fs::XattrFlags::empty()).unwrap();
            }
            let err = destination(file.to_str().unwrap(), true).err().unwrap();
            assert!(err.to_string().contains("access control list"), "{err}");
            assert_eq!(std::fs::read(&file).unwrap(), b"old");
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }
}

pub(crate) use aaf_export::export_aaf;
mod bundle;
mod import;
mod in_memory;
mod locked_take;
#[cfg(any(unix, windows))]
pub(crate) fn relink_path(path: &Path) -> Result<&str> {
    import::Link::storable(path)
}
#[cfg(any(unix, windows))]
pub mod managed;
mod midi;
mod midi_take;
mod open;
#[cfg(not(target_arch = "wasm32"))]
mod overviews;
#[cfg(target_arch = "wasm32")]
#[path = "io/overviews_wasm.rs"]
mod overviews;
#[cfg(any(unix, windows))]
pub(crate) use overviews::MediaFolders;
pub use overviews::finish_overviews;
mod record;
mod render;
mod session;
mod strip;
#[cfg(test)]
mod tests_src_quality;
pub(crate) mod track_bounce_delivery;

use bundle::BundleLimits;
pub use bundle::{BUNDLE_EXTENSION, open_session_bytes, session_bundle};
pub(crate) use import::RenderFolder;
use import::soundtrack_name;
pub(crate) use import::{
    DecodedAudioUse, MAX_IMPORT_SAMPLES, Placed, at_rate, decode_whole, fits_whole, limit_within, new_track_format, place_decoded, response_at_rate,
    stamp_at_rate, why_unconverted,
};
pub use import::{
    DecodedImport, ImportTo, LargeImport, PreparedMovie, add_source, decode_import, decode_import_into, frames_on_disk, import_audio_bytes,
    load_sampler_bytes, prepare_movie, relink_videos, remaining_beside_disk, remaining_decoded_audio,
};
#[cfg(test)]
pub(crate) use import::{ImportLimit, SessionAudioLimit, WHOLE_READS};
#[cfg(any(unix, windows))]
pub use import::{decode_into, decode_link};
pub(crate) use in_memory::{InMemory, is_short, noted};
pub(crate) use locked_take::edit_locked_names_per_clip;
pub use locked_take::{
    HeldTake, LockedTakes, OverEditLocked, PlacedHeldTakes, edit_locked_names_under_held, edit_locked_under_held, place_held_takes,
};
pub(crate) use locked_take::{TakesOverLocked, place_take_clips};
pub use midi::{export_midi, import_midi_bytes};
pub use midi_take::{
    MAX_MIDI_TAKE_EVENTS, MAX_RETRO_EVENTS, MidiPass, MidiRecordInput, MidiTake, MidiTakeBuilder, MidiTakeData, MidiTakeEvent, MidiTakePart,
    add_midi_recording, add_midi_recording_from, add_midi_recording_parts, add_midi_take, add_retro_recording, midi_inputs_of, midi_record_inputs,
    midi_safe_take_inputs, records_midi,
};
pub use open::{LoadedSession, OpenProgress, OpenRequest};
#[cfg(test)]
pub(crate) use record::{FAIL_TAKE_READ_OF, FAIL_TAKE_READS, REFUSE_PUBLICATION, take_names};
pub use record::{
    PlacedFile, PlacedRecording, PublishedTakes, Recording, Take, TakePlan, add_loop_playlists, add_recording, bytes_to_publish, delete_takes,
    finish_recording, finish_recording_cut_off, finish_recording_keeping, finish_recording_published, live_span, live_span_placed, place_recording,
    publish_takes, record_folder, refused_takes, take_file_samples, take_header, take_inputs, take_into, take_part,
};
pub(crate) use record::{deleted_from_connected_folder, is_take, place_recording_reporting, take_file};
pub use render::{
    FailedPlugin, MissingAudio, MissingPlugin, NAMED_MISSING_AUDIO, commit_track, consolidate, fit_name, merge_to_stereo, name_part, refuse_longer,
    render_clip_gain, render_limit, sanitize_name, sounding_end,
};
pub(crate) use render::{
    RENDER_BLOCK, Render, RenderOut, RenderedFiles, add_rendered, add_whole, begin_rendered, copy_blocks, end_rendered, go_on, last_ring_tick,
    missing_audio, note_failed_plugins, note_missing_plugins, refuse_missing_clip, render_audio, render_clips_to, render_clips_whole,
    render_track_checked, report_failed_plugins, report_missing_audio, report_missing_plugins, take_rendered, with_ending,
};
#[cfg(test)]
pub(crate) use session::StreamThreshold;
pub(crate) use session::{
    Hold, SourceReader, backup_original, cut_short, followed_from, frames_to_save, linked, may_stream, open_session_linked, save_session_warned,
    still_write_again,
};
pub use session::{changed_on_disk, follow_saved_copy, open_session, save_copy, save_session, save_session_copy, session_copy_preview};
pub(crate) use session::{held_by, save_session_copy_to};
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
} else if cfg!(all(
    any(target_os = "linux", target_os = "android"),
    any(target_arch = "mips", target_arch = "mips32r6", target_arch = "mips64", target_arch = "mips64r6")
)) {
    0x80
} else if cfg!(all(any(target_os = "linux", target_os = "android"), any(target_arch = "sparc", target_arch = "sparc64"))) {
    0x4000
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

/// Whether `folder` can be listed and holds a file or folder other than the lock publishing a take
/// leaves there, even in the mount point of a drive that is away.
pub(crate) fn folder_holds_other_files(folder: &Path) -> bool {
    const PUBLISH_LOCK: &str = ".craft-bwf-pending-publish.lock";
    std::fs::read_dir(folder).is_ok_and(|mut entries| entries.any(|entry| entry.is_ok_and(|entry| entry.file_name() != PUBLISH_LOCK)))
}

/// Is there anything at `path` (a file, a folder, a link) inside the automation write root? A
/// command about to write there asks this, not [`file_found`]: a file the read root hides is still
/// written over. Outside the write root nothing is written, so nothing is probed.
pub fn writable_entry_found(path: impl AsRef<Path>) -> bool {
    let path = path.as_ref();
    crate::file_access::check_write(path).is_ok() && std::fs::symlink_metadata(path).is_ok()
}

/// Is there nothing at `path` any more (no file, folder or link)? False when that can't be told, as in a folder that
/// can't be searched.
pub(crate) fn is_gone(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
}

/// Is there a folder at `path` the automation read root lets us see? Like [`file_found`], a path outside the root
/// is reported as not found.
pub fn folder_found(path: impl AsRef<Path>) -> bool {
    let path = path.as_ref();
    crate::file_access::check_read(path).is_ok() && path.is_dir()
}

/// The regular files directly in `folder`, unsorted; none when the folder does not exist (yet).
/// A folder outside the automation read root is refused, and any other failure to list it, or to read one of its
/// entries, is an error rather than a shorter list.
pub(crate) fn folder_files(folder: &Path) -> Result<Vec<PathBuf>> {
    Ok(folder_contents(folder)?.0)
}

/// [`folder_files`], and the folders directly in `folder`. Links are neither.
pub(crate) fn folder_contents(folder: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    crate::file_access::check_read(folder).map_err(EngineError::Io)?;
    let err = |err: std::io::Error| EngineError::Io(format!("{}: {err}", folder.display()));
    let (mut files, mut folders) = (Vec::new(), Vec::new());
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((files, folders)),
        Err(e) => return Err(err(e)),
    };
    for entry in entries {
        let entry = entry.map_err(err)?;
        let kind = entry.file_type().map_err(err)?;
        if kind.is_file() {
            files.push(entry.path());
        } else if kind.is_dir() {
            folders.push(entry.path());
        }
    }
    Ok((files, folders))
}

/// A search of folders for files: what it left out, and how many more entries it may look at.
pub(crate) struct FolderWalk {
    pub left: usize,
    pub truncated: bool,
    pub skipped: Vec<(PathBuf, String)>,
}

impl FolderWalk {
    /// The files with extension `ext` in `folder` and up to eight folders down.
    pub(crate) fn files_below(&mut self, folder: &Path, ext: &str) -> Vec<PathBuf> {
        let (mut files, mut folders) = (Vec::new(), vec![(folder.to_path_buf(), 0)]);
        while let Some((folder, depth)) = folders.pop() {
            let listed = crate::file_access::check_read(&folder).and_then(|()| std::fs::read_dir(&folder).map_err(|e| e.to_string()));
            let entries = match listed {
                Ok(entries) => entries,
                Err(why) => {
                    self.skipped.push((folder, why));
                    continue;
                }
            };
            for entry in entries {
                let read = entry.and_then(|entry| Ok((entry.path(), entry.file_type()?)));
                let (path, kind) = match read {
                    Ok(read) => read,
                    Err(why) => {
                        self.skipped.push((folder.clone(), why.to_string()));
                        continue;
                    }
                };
                if self.left == 0 {
                    self.truncated = true;
                    return files;
                }
                self.left -= 1;
                if kind.is_dir() {
                    if depth < 8 {
                        folders.push((path, depth + 1));
                    } else {
                        self.skipped.push((path, "more than eight folders down".into()));
                    }
                } else if let Some(why) = kind.is_symlink().then(|| crate::file_access::check_read(&path).err()).flatten() {
                    self.skipped.push((path, why));
                } else if kind.is_symlink() && path.is_dir() {
                    self.skipped.push((path, "a link to a folder: give `folder` to look there".into()));
                } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)) {
                    files.push(path);
                }
            }
        }
        files
    }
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

/// Whether there is a file at `path` that the read roots allow to look at.
fn is_file(path: &Path) -> bool {
    crate::file_access::check_read(path).is_ok() && path.is_file()
}

/// The full path of a link that isn't one, stored in the session file `session`, for storing it in
/// a session elsewhere. `None` when it was saved on another system and can't be used on this one
/// (`C:\take.mxf` counts as relative on Unix, `/Volumes/take.mxf` on Windows): it is kept as
/// written. An error when it is refused for any other reason, as from another folder the same text
/// could name another file.
fn path_from(stored: &str, session: &Path) -> std::result::Result<Option<PathBuf>, String> {
    // Windows itself writes a path from the top of the session's drive with `\`.
    if cfg!(windows) && stored.starts_with('/') {
        return Ok(None);
    }
    let session = std::path::absolute(session).unwrap_or_else(|_| session.to_path_buf());
    match craft_docpath::resolve(stored, Some(&session)) {
        Ok(path) => Ok(path.is_absolute().then_some(path)),
        Err(craft_docpath::Refused::Network) => Ok(None),
        Err(why) => Err(format!("not opened: {why}")),
    }
}

/// Whether the Media Folders in use hold a verified copy of the identified recording `src`, which is
/// where reopening a session looks for it when its saved path can't be opened. False for a source
/// without an identity, with the folders off, or where there are none (the browser).
pub(crate) fn media_folders_hold(e: &Engine, src: &Source) -> bool {
    #[cfg(any(unix, windows))]
    return managed::Finder::holds(e, src);
    #[cfg(not(any(unix, windows)))]
    return {
        let _ = (e, src);
        false
    };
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

/// Create only the export's own folder. Report creation for rollback and existing contents for the user.
/// On unix the folder is made with `mode` (less what the umask takes away), so it never has more
/// access than asked for, even for a moment.
pub(crate) fn make_export_dir(dir: &str, mode: u32) -> Result<(bool, bool)> {
    if cfg!(target_arch = "wasm32") {
        return Ok((false, false));
    }
    crate::file_access::check_write(dir).map_err(EngineError::Io)?;
    let path = Path::new(dir);
    #[cfg(unix)]
    let builder = {
        let mut builder = std::fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, mode);
        builder
    };
    #[cfg(not(unix))]
    let builder = {
        let _ = mode;
        std::fs::DirBuilder::new()
    };
    match builder.create(path) {
        Ok(()) => Ok((true, false)),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && path.is_dir() => {
            Ok((false, std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_some())))
        }
        Err(e) => Err(EngineError::Io(format!("{dir}: {e}"))),
    }
}

/// The full path of the export folder `dir`, without a `..` in it. Windows takes those out by itself; elsewhere the
/// folder before one can be a link, so the disk is asked.
pub(crate) fn full_export_dir(dir: &str) -> Option<PathBuf> {
    let full = std::path::absolute(dir).ok()?;
    if !full.components().any(|c| c == std::path::Component::ParentDir) {
        return Some(full);
    }
    crate::file_access::check_write(&full).ok()?;
    std::fs::canonicalize(full).ok()
}

/// Best-effort removal of a folder this process has just created, only while it is empty.
fn remove_empty_dir(dir: &str) {
    let _ = std::fs::remove_dir(dir);
}

/// Create the folder `dir`, but not its parents, inside the automation write root when there is one.
#[cfg(not(target_arch = "wasm32"))]
fn make_folder_in_place(dir: &Path) -> Result<()> {
    crate::file_access::check_write(dir).map_err(EngineError::Io)?;
    match std::fs::create_dir(dir) {
        Err(err) if err.kind() != std::io::ErrorKind::AlreadyExists => Err(EngineError::Io(format!("{}: {err}", dir.display()))),
        _ => Ok(()),
    }
}

/// An error unless files can be written to Media Folder `dir` now: inside the automation write root
/// when there is one, and connected. It isn't made when it's missing: that would hide that its
/// drive is away.
#[cfg(any(unix, windows))]
pub(crate) fn check_folder(dir: &Path) -> Result<()> {
    crate::file_access::check_write(dir).map_err(EngineError::Io)?;
    if !dir.is_dir() {
        return Err(EngineError::Io(format!("the Media Folder isn't connected: {}", dir.display())));
    }
    Ok(())
}

/// The folder the file system holding `folder` is mounted at; `None` when that is the root of the
/// disk, and on Windows, where a folder on a drive that is away can't be opened.
/// A path rather than the drive's number or name: those can change each time it is mounted, and a
/// network share may have none. Nothing is read but which file system the folders are on, for a
/// Media Folder that was checked and the folders above it, which can be outside the read root.
#[cfg(unix)]
pub(crate) fn mount_of(folder: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let device = |dir: &Path| std::fs::metadata(dir).map(|m| m.dev()).ok();
    let folder = std::fs::canonicalize(folder).ok()?;
    let on = device(&folder)?;
    folder.ancestors().find(|dir| dir.parent().and_then(device).is_some_and(|above| above != on)).map(Path::to_owned)
}

#[cfg(windows)]
pub(crate) fn mount_of(_: &Path) -> Option<PathBuf> {
    None
}

#[cfg(not(target_arch = "wasm32"))]
/// A file [`open_read`] or [`create_new_file`] opened.
pub(crate) type OpenFile = std::fs::File;

/// Whether a file's content is kept online (OneDrive, iCloud), so reading it would download it.
#[cfg(windows)]
pub fn kept_online(m: &std::fs::Metadata) -> bool {
    const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
    const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    std::os::windows::fs::MetadataExt::file_attributes(m) & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS) != 0
}

/// Whether a file's content is kept online (OneDrive, iCloud), so reading it would download it.
#[cfg(target_os = "macos")]
pub fn kept_online(m: &std::fs::Metadata) -> bool {
    const SF_DATALESS: u32 = 0x4000_0000;
    std::os::macos::fs::MetadataExt::st_flags(m) & SF_DATALESS != 0
}

/// Whether a file's content is kept online, so reading it would download it: not known here.
#[cfg(not(any(windows, target_os = "macos")))]
pub fn kept_online(_: &std::fs::Metadata) -> bool {
    false
}

#[cfg(not(target_arch = "wasm32"))]
/// An audio file to be listened to without importing it (`file.preview_audio`). Nothing of it is
/// read before [`PreviewSource::decoder`], which can take long: some formats are read from end to
/// end to tell their length.
#[derive(Debug)]
pub struct PreviewSource {
    /// `None` until the decoder opens it.
    file: Option<std::fs::File>,
    path: PathBuf,
    /// The largest file of a format that is read whole, in bytes.
    most: u64,
    /// Whether one kept online may be downloaded.
    download: bool,
}

/// Why a preview that may not download leaves a file alone.
#[cfg(not(target_arch = "wasm32"))]
const LEFT_ONLINE: &str = "this file is kept online";
#[cfg(not(target_arch = "wasm32"))]
const TOO_LARGE: &str = "too large to look into";
#[cfg(not(target_arch = "wasm32"))]
const NO_SOUND: &str = "no sound in this movie";
/// What craft-audio says of a WAV or AIFF header that is wrong in itself, however much of the file it
/// is shown. A chunk it says is missing may only be further in than was looked.
#[cfg(not(target_arch = "wasm32"))]
const WRONG_HEADER: [&str; 7] =
    ["WAV declares", "bits per sample", "fmt chunk too short", "WAVE_FORMAT_EXTENSIBLE", "AIFF declares zero", "AIFF sample", "invalid sample rate"];

#[cfg(not(target_arch = "wasm32"))]
impl PreviewSource {
    /// Opens the file at `path`, once the read roots allow it.
    pub fn open(path: &Path) -> Result<PreviewSource> {
        Ok(PreviewSource { file: Some(open_read(path)?), path: path.to_owned(), most: u64::MAX, download: true })
    }

    /// The file at `path`, not looked at before the decoder opens it on whatever thread asks for
    /// that: a sleeping drive takes seconds to answer. The read roots in force there apply, so this
    /// is not for a path automation named.
    pub fn later(path: &Path) -> PreviewSource {
        PreviewSource { file: None, path: path.to_owned(), most: u64::MAX, download: true }
    }

    /// Refuses the file if it is larger than `bytes` and not of a format read a block at a time
    /// (WAV, AIFF), for what is only looked into and not worth the memory.
    #[must_use]
    pub fn at_most(self, bytes: u64) -> PreviewSource {
        PreviewSource { most: bytes, ..self }
    }

    /// Refuses the file if it is kept online and `download` is false.
    #[must_use]
    pub fn downloading(self, download: bool) -> PreviewSource {
        PreviewSource { download, ..self }
    }

    /// Whether `error`, from [`PreviewSource::decoder`], only says that the file was left online.
    pub fn left_online(error: &str) -> bool {
        error.ends_with(LEFT_ONLINE)
    }

    /// Whether `error`, from [`PreviewSource::decoder`], only says that the file is larger than
    /// [`PreviewSource::at_most`] allows, or a movie without sound: nothing is wrong with it.
    pub fn sound_file(error: &str) -> bool {
        error.ends_with(TOO_LARGE) || error.ends_with(NO_SOUND)
    }

    pub fn downloads(&self) -> bool {
        self.download
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads the file's headers. Returns its audio, from the start, and the speakers its channels
    /// are for: those of the track an import would make. Reading fails once `wanted` says no.
    pub fn decoder(
        self,
        wanted: impl Fn() -> bool + Send + Sync + 'static,
    ) -> std::result::Result<(craft_audio::Decoder<'static>, soundcraft_model::ChannelFormat), String> {
        let ext = self.path.extension().and_then(std::ffi::OsStr::to_str).map(str::to_ascii_lowercase);
        let left_online = || format!("{}: {LEFT_ONLINE}", self.path.display());
        let file = match self.file {
            Some(file) => file,
            None => {
                // Not even opened where its name says it is online, which is asked only where it may be read.
                let may_look = || crate::file_access::check_read(&self.path).is_ok();
                if !self.download && may_look() && std::fs::metadata(&self.path).is_ok_and(|m| kept_online(&m)) {
                    return Err(left_online());
                }
                open_read(&self.path).map_err(|e| e.to_string())?
            }
        };
        // What is read is what was opened: a sync client may have put another file under the name since.
        if !self.download && file.metadata().is_ok_and(|m| kept_online(&m)) {
            return Err(left_online());
        }
        // The others may have to be held in memory whole only to be opened.
        let in_blocks = matches!(ext.as_deref(), Some("wav" | "wave" | "bwf" | "rf64" | "aif" | "aiff" | "aifc"));
        let large = craft_audio::ByteSource::len(&file) > self.most;
        let too_large = || format!("{}: {TOO_LARGE}", self.path.display());
        if large && !in_blocks {
            return Err(too_large());
        }
        let source = std::sync::Arc::new(WhileWanted { file, wanted });
        let mut form = [0; 12];
        // (a file too short for it is not large; where it can't be read, opening the file says why)
        let _ = craft_audio::ByteSource::read_at(&*source, 0, &mut form);
        let aiff = form.starts_with(b"FORM");
        if large && !(aiff && form.ends_with(b"AIFF")) {
            // Compressed samples (ADPCM, A-law) are read whole in these formats too, plain AIFF aside: the header tells.
            let start = FileStart(std::sync::Arc::clone(&source));
            let plays = craft_audio::Decoder::open(start, ext.as_deref(), &craft_audio::DecodeOptions::default());
            match plays.map(|dec| dec.info().codec == craft_audio::CodecId::Pcm) {
                Ok(true) => {}
                Ok(false) => return Err(too_large()),
                // An AIFF-C may have its header at the end, and a WAV long chunks before the one that tells.
                Err(e) if (aiff || form.ends_with(b"WAVE")) && !WRONG_HEADER.iter().any(|w| e.to_string().contains(w)) => {
                    return Err(too_large());
                }
                Err(e) => return Err(format!("{}: {e}", self.path.display())),
            }
        }
        // A movie says in its header that it has no sound; the decoder would read all of it to find out.
        let movie = matches!(ext.as_deref(), Some("mov" | "mp4" | "mkv" | "webm"));
        if movie {
            // A damaged one was read whole to learn that, so once is enough.
            let tracks = craft_audio::tracks_of(std::sync::Arc::clone(&source), ext.as_deref());
            if tracks.map_err(|e| format!("{}: {e}", self.path.display()))?.is_empty() {
                return Err(format!("{}: {NO_SOUND}", self.path.display()));
            }
        }
        let dec = craft_audio::Decoder::open(source, ext.as_deref(), &craft_audio::DecodeOptions::default())
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
        let format = import::new_track_format(usize::from(dec.info().channels));
        Ok((dec, format))
    }
}

/// A file that can be read only while `wanted` says yes, so reading a long one can be given up.
#[cfg(not(target_arch = "wasm32"))]
struct WhileWanted<F> {
    file: std::fs::File,
    wanted: F,
}

#[cfg(not(target_arch = "wasm32"))]
impl<F: Fn() -> bool> craft_audio::ByteSource for WhileWanted<F> {
    fn len(&self) -> u64 {
        craft_audio::ByteSource::len(&self.file)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
        // Some formats are read whole in one call.
        const PIECE: usize = 1 << 20;
        let mut at = offset;
        for piece in buf.chunks_mut(PIECE) {
            if !(self.wanted)() {
                return Err(std::io::Error::other("no longer wanted"));
            }
            self.file.read_at(at, piece)?;
            at += piece.len() as u64;
        }
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// The first part of a file, as if there were no more: enough for its header.
struct FileStart<S>(std::sync::Arc<S>);

#[cfg(not(target_arch = "wasm32"))]
impl<S: craft_audio::ByteSource> craft_audio::ByteSource for FileStart<S> {
    fn len(&self) -> u64 {
        self.0.len().min(16 << 20)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
        self.0.read_at(offset, buf)
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Opens the file at `path` for reading, once the read roots allow it: for reading it a block at a
/// time. Only a regular file qualifies, as for [`read_file`]: the type is checked before the open
/// and again on the opened handle, which never waits for a pipe's writer.
pub(crate) fn open_read(path: &Path) -> Result<std::fs::File> {
    crate::file_access::check_read(path).map_err(EngineError::Io)?;
    let err = |err: std::io::Error| EngineError::Io(format!("{}: {err}", path.display()));
    let not_regular = || EngineError::Io(format!("{}: not a regular file", path.display()));
    if !std::fs::metadata(path).map_err(err)?.is_file() {
        return Err(not_regular());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, O_NONBLOCK);
    let file = options.open(path).map_err(err)?;
    if !file.metadata().map_err(err)?.is_file() {
        return Err(not_regular());
    }
    Ok(file)
}

#[cfg(not(target_arch = "wasm32"))]
/// [`make_dir`] for a folder of unsaved work: owner-only on Unix, as the autosaves are.
pub(crate) fn make_private_dir(dir: &Path) -> Result<()> {
    crate::file_access::check_write(dir).map_err(EngineError::Io)?;
    crate::autosave::create_folder(dir).map_err(|err| EngineError::Io(format!("{}: {err}", dir.display())))
}

#[cfg(not(target_arch = "wasm32"))]
/// Creates `path` as a new file to write, once the write roots allow it; `None` when something
/// of that name exists already, which is never opened.
pub(crate) fn create_new_file(path: &Path) -> Result<Option<std::fs::File>> {
    crate::file_access::check_write(path).map_err(EngineError::Io)?;
    match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(f) => Ok(Some(f)),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(None),
        Err(err) => Err(EngineError::Io(format!("{}: {err}", path.display()))),
    }
}

/// Removes a file this engine wrote and no longer wants (a conversion that failed), if the write
/// roots allow it.
pub(crate) fn remove_written(path: &Path) {
    if crate::file_access::check_write(path).is_ok() {
        let _ = std::fs::remove_file(path);
    }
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

/// Whether the folder `path` resolves. Only for the parent of a destination that passed
/// `check_write`: it asks for no read access, which a write root doesn't grant.
pub(crate) fn folder_resolves(path: &Path) -> bool {
    path.canonicalize().is_ok()
}

/// The size and last change of the regular file at `path`, inside the automation read root when
/// there is one; `None` when nothing is there. A caller can check a file's size before reading it.
pub(crate) fn file_stamp(path: impl AsRef<Path>) -> Result<Option<(u64, std::time::SystemTime)>> {
    let path = path.as_ref();
    crate::file_access::check_read(path).map_err(EngineError::Io)?;
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() => Ok(Some((m.len(), m.modified().unwrap_or(std::time::UNIX_EPOCH)))),
        Ok(_) => Err(EngineError::Io(format!("{}: not a file", path.display()))),
        // A path that runs through a file names no file either (Windows says not found; Unix, not a directory).
        Err(err) if matches!(err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => Ok(None),
        Err(err) => Err(EngineError::Io(format!("{}: {err}", path.display()))),
    }
}

/// Takes the operating system's exclusive lock on the file `path` (created empty if missing,
/// never truncated), inside the automation write root when there is one, without waiting:
/// `Ok(None)` when someone else holds it. The lock lasts as long as the returned file and dies
/// with its process, so a run that stops mid-save leaves no lock behind; the file itself stays.
pub(crate) fn try_lock_file(path: impl AsRef<Path>) -> Result<Option<FileLock>> {
    let path = path.as_ref();
    crate::file_access::check_write(path).map_err(EngineError::Io)?;
    let err = |err: std::io::Error| EngineError::Io(format!("{}: {err}", path.display()));
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path).map_err(err)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(FileLock { file })),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(err(e)),
    }
}

/// A file this process has locked; let go when dropped. Closing it alone is not enough on Unix: a program another
/// thread is starting at that moment has the file open too until it runs, and would keep the lock until then.
pub(crate) struct FileLock {
    file: std::fs::File,
}

impl Drop for FileLock {
    fn drop(&mut self) {
        // Fails where the file system has no locks: nothing was held there.
        let _ = self.file.unlock();
    }
}

/// Reads the file at `path`, inside the automation read root when there is one, but never more
/// than `limit` + 1 bytes: a result longer than `limit` means the file is larger, however it grew.
/// Only a regular file is read: the type is checked on the opened handle, so nothing swapped in after a check by name
/// is read. On the unix targets whose `O_NONBLOCK` this file knows, the open doesn't wait for a FIFO's writer either;
/// on other unix targets it can.
pub(crate) fn read_file_capped(path: impl AsRef<Path>, limit: u64) -> Result<Vec<u8>> {
    use std::io::Read as _;
    let path = path.as_ref();
    crate::file_access::check_read(path).map_err(EngineError::Io)?;
    let err = |err: std::io::Error| EngineError::Io(format!("{}: {err}", path.display()));
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, O_NONBLOCK);
    let file = options.open(path).map_err(err)?;
    if !file.metadata().map_err(err)?.is_file() {
        return Err(EngineError::Io(format!("{}: not a regular file", path.display())));
    }
    let mut data = Vec::new();
    file.take(limit.saturating_add(1)).read_to_end(&mut data).map_err(err)?;
    Ok(data)
}

/// Moves the file at `from` to `to` (replacing it), both inside the automation write root when
/// there is one. Nothing is read, so a file of any size moves at once.
pub(crate) fn rename_path(from: impl AsRef<Path>, to: impl AsRef<Path>) -> Result<()> {
    let (from, to) = (from.as_ref(), to.as_ref());
    crate::file_access::check_write(from).map_err(EngineError::Io)?;
    crate::file_access::check_write(to).map_err(EngineError::Io)?;
    std::fs::rename(from, to).map_err(|err| EngineError::Io(format!("{}: {err}", from.display())))
}

/// Removes the file at `path`, inside the automation write root when there is one: `Ok(false)` when nothing was
/// there.
pub(crate) fn remove_path(path: impl AsRef<Path>) -> Result<bool> {
    let path = path.as_ref();
    crate::file_access::check_write(path).map_err(EngineError::Io)?;
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(EngineError::Io(format!("{}: {err}", path.display()))),
    }
}

/// Place a movie prepared for this session's rate ([`prepare_movie`]): a Video track clip spanning
/// the picture (the movie is referenced by `path`, never copied) plus its audio on a new audio
/// track when it has a usable audio stream. Fails only when the file has neither a readable picture
/// nor audio.
pub(crate) fn place_movie(e: &mut Engine, path: &str, movie: PreparedMovie, at: Samples) -> Result<Value> {
    let stem = Path::new(path).file_stem().and_then(OsStr::to_str).unwrap_or("Video").to_string();
    // Nothing is placed for a file with neither picture nor audio.
    if let (Err(verr), Err(aerr)) = (&movie.picture, &movie.audio) {
        return Err(EngineError::Io(format!("{path}: {verr}; no usable audio stream ({aerr})")));
    }
    // Nothing after this fails, so a file the soundtrack was converted to is kept as soon as its clip is placed.
    // The session may hold more by now than it did when the soundtrack was read: then it is left out, with the reason.
    let audio = movie.audio.and_then(|d| d.fit_in(e.session()).and_then(|()| place_decoded(e, &soundtrack_name(path), d, Some(path), None, at))).map(
        |(placed, file)| {
            file.keep();
            placed
        },
    );
    let info = match (movie.picture, &audio) {
        (Ok(info), _) => info,
        (Err(verr), Ok(a)) => {
            e.message(format!("{stem}: imported the audio; no picture ({verr})"));
            return Ok(json!({"audio": a, "video": Value::Null, "video_error": verr}));
        }
        (Err(verr), Err(aerr)) => return Err(EngineError::Io(format!("{path}: {verr}; no usable audio stream ({aerr})"))),
    };
    // The file that was read, also when `path` is a link that names another one by now.
    let abs = movie.key.to_string_lossy().into_owned();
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

fn bounce_error(message: &str) -> EngineError {
    EngineError::BadParams("file.bounce_mix".into(), message.into())
}

/// A bounce of the main mix, or of one bus, over a range, written to its file block by block so no
/// session-rate bounce has to fit in memory, and rendered a slice at a time ([`Bounce::step`]) so a UI can show
/// progress. The file appears at its path only once complete; a bounce that fails, or is dropped
/// unfinished, leaves any older file there alone.
pub struct Bounce {
    session: soundcraft_mix::PreparedSendSession,
    destination: PathBuf,
    requested_path: PathBuf,
    replace: bool,
    write_roots: Option<Arc<crate::file_access::AutomationRoots>>,
    range: Range,
    sample_rate: SampleRate,
    frames: usize,
    source_frames: usize,
    /// Converts one folded render block at a time; reset between normalization passes.
    conversion: Option<soundcraft_dsp::offline::StreamResampler>,
    delivered_at: usize,
    bus: Option<BusId>,
    fold: Option<ChannelFormat>,
    normalize: bool,
    /// Loudness normalization instead (see [`Bounce::with_loudness`]).
    loudness: Option<LoudnessTarget>,
    /// Measuring the peak or the loudness to normalize to, the first of two passes.
    measuring: bool,
    /// The normalization gain applied (dB) and what a loudness target came to.
    gain_db: f32,
    outcome: Option<LoudnessOutcome>,
    render: soundcraft_mix::RangeRender,
    alignment: soundcraft_mix::Alignment,
    block: Vec<Vec<f32>>,
    done: usize,
    gain: f32,
    peak: f32,
    meter: soundcraft_dsp::meter::LoudnessMeter,
    /// The file has an integer bit depth, so the encoder clips to full scale (a float file keeps its headroom).
    integer: bool,
    enc: Option<craft_audio::FileEncoder<Out>>,
    reads: Vec<(soundcraft_model::SourceId, u64)>,
    /// The plugins that dropped out in a pass already done.
    failed_plugins: Vec<FailedPlugin>,
    /// The audio that is missing from the passes already done.
    missing_audio: Vec<MissingAudio>,
    /// The plugins that were switched off after a crash when the bounce began, by track.
    switched_off: Vec<(TrackId, String)>,
    /// The error that stopped the bounce. A later `step` returns it again instead of finishing a file that is
    /// missing the block that failed.
    failed: Option<EngineError>,
    #[cfg(not(target_arch = "wasm32"))]
    background_publication: bool,
    #[cfg(not(target_arch = "wasm32"))]
    publication: Option<std::thread::JoinHandle<Result<Bounced>>>,
}

/// The Broadcast Wave stamp of timeline position `at`: the session's timecode start plus `at`, in
/// samples since midnight (`bext` TimeReference; 0 before midnight).
fn time_stamp(s: &Session, at: Samples, rate: SampleRate) -> craft_audio::BwfInfo {
    let source = u128::from(u64::try_from(s.timecode_start.saturating_add(at)).unwrap_or(0));
    let session_hz = u128::from(s.sample_rate.hz().max(1));
    let scaled = (source * u128::from(rate.hz()) + session_hz / 2) / session_hz;
    let time_reference = u64::try_from(scaled).unwrap_or(u64::MAX);
    craft_audio::BwfInfo::default().with_time_reference(time_reference)
}

/// A loudness to normalize a bounce to: integrated loudness (LUFS, ITU-R BS.1770 / EBU R128) and
/// a true-peak ceiling (dBTP). The ceiling is hard: the written samples' true peak stays at or under
/// it, even when the loudness cannot be measured (the bounce is then lowered to it, never raised).
/// Every format a bounce writes is PCM or lossless, so the file holds those samples.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoudnessTarget {
    pub lufs: f32,
    pub true_peak_ceiling_db: f32,
}

/// What a loudness-normalized bounce came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoudnessOutcome {
    /// The gain brought it to the target.
    Reached,
    /// The true-peak ceiling held the gain back, so the file is quieter than the target.
    CeilingHeld,
    /// Silence, or too short to measure (under one 400 ms gating block): written at unity gain,
    /// or lowered to the true-peak ceiling when its true peak is over it.
    Unmeasured,
    /// Sound, but every 400 ms block is under the -70 LUFS absolute gate, so it has no
    /// integrated loudness to move: written at unity gain, or lowered to the true-peak ceiling
    /// when its true peak is over it.
    TooQuiet,
    /// The gain was applied, but the written file measures more than [`LOUDNESS_TOLERANCE_LU`]
    /// away from the target: blocks it pushed under the -70 LUFS gate no longer count.
    Missed,
    /// The written true peak is over the ceiling: the second pass rendered louder than the first
    /// measured (a plugin that does not render the same twice), so the gain could not hold it.
    CeilingExceeded,
}

/// How far over the ceiling the written true peak may measure (float rounding) before it counts as
/// over.
const CEILING_TOLERANCE_DB: f32 = 0.001;

/// How far from the target a loudness-normalized bounce may measure and still count as reached.
pub const LOUDNESS_TOLERANCE_LU: f32 = 0.5;

/// A finished bounce: the size of its file and its levels (`lufs` and `true_peak_db` as written).
#[derive(Debug, Clone, PartialEq)]
pub struct Bounced {
    pub bytes: u64,
    /// Its length, which is more than [`Bounce::frames`] when a plugin's latency went up on the way.
    pub frames: usize,
    pub peak_db: f32,
    pub lufs: f32,
    pub true_peak_db: f32,
    /// The normalization gain applied (0 without normalization).
    pub gain_db: f32,
    /// Set when the bounce was normalized to a loudness.
    pub loudness: Option<LoudnessOutcome>,
    /// The plugins missing from part of it.
    pub failed_plugins: Vec<FailedPlugin>,
    /// The plugins that could not be loaded: the file is without them.
    pub missing_plugins: Vec<MissingPlugin>,
    /// The audio it was rendered without, because the file is missing.
    pub missing_audio: Vec<MissingAudio>,
    /// The names of the plugins it is without because they are switched off after a crash.
    pub left_out: BTreeSet<String>,
}

/// Settings for the delivered mix; rendering and plugins stay at the session rate.
#[derive(Debug, Clone, Copy)]
pub struct BounceDelivery {
    pub sample_rate: SampleRate,
    pub normalize: bool,
    pub fold_stereo: bool,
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
        let sample_rate = s.sample_rate;
        Self::new_at_rate(s, path, r, opts, bus, BounceDelivery { sample_rate, normalize, fold_stereo })
    }

    /// An independently selected delivery rate. Equal rates use the existing incremental path;
    /// differing rates use a bounded planar conversion.
    pub fn new_at_rate(s: Arc<Session>, path: &Path, r: Range, opts: &EncodeOptions, bus: Option<BusId>, delivery: BounceDelivery) -> Result<Bounce> {
        let BounceDelivery { sample_rate, normalize, fold_stereo } = delivery;
        crate::file_access::check_write(path).map_err(EngineError::Io)?;
        check_replaceable(path)?;
        check_bounce_window("file.bounce_mix", r)?;
        let (source_frames, frames, channels) = bounce_plan(&s, r, fold_stereo, bus, sample_rate)?;
        let (fmt, layout_channels, fold) = bounce_layout(&s, bus, fold_stereo);
        if layout_channels != channels {
            return Err(bounce_error("bounce layout differs from its planned channel count"));
        }
        let requested_path = path.to_path_buf();
        let path = if cfg!(target_arch = "wasm32") {
            path.to_path_buf()
        } else {
            std::path::absolute(path).map_err(|err| EngineError::Io(err.to_string()))?
        };
        if !cfg!(target_arch = "wasm32") && bounce_targets_media(&s, &path, None, false) {
            return Err(EngineError::BadParams("file.bounce_mix".into(), "choose a destination not used by session media".into()));
        }
        let converting = sample_rate != s.sample_rate;
        let conversion = converting.then(|| soundcraft_dsp::offline::StreamResampler::new(channels, s.sample_rate.hz(), sample_rate.hz()));
        // Broadcast Wave stores the timeline stamp in samples at the file's delivery rate.
        let mut opts = opts.clone();
        opts.bwf.get_or_insert_with(|| time_stamp(&s, r.start, sample_rate));
        let wide = u16::try_from(channels).unwrap_or(u16::MAX);
        let opts = &opts.with_layout(craft_audio::ChannelLayout::from_mask_and_channels(fmt.channel_mask(), wide));
        let enc = (|| -> std::result::Result<_, craft_audio::AudioError> {
            let enc = craft_audio::FileEncoder::new(Out::create(&path)?, opts, sample_rate.hz(), wide)?;
            enc.check_room(u64::try_from(frames).unwrap_or(u64::MAX))?;
            Ok(enc)
        })()
        .map_err(|err| EngineError::Io(format!("{}: {err}", path.display())))?;
        let render = soundcraft_mix::RangeRender::new(&s, bus, r, 1024);
        // Plugins load with the first block of each pass, and one may be let go again before that: it stays out of the
        // whole file, as the bounce says.
        let switched_off = crate::cmd::clap::held_by_track(&s);
        let s = crate::cmd::clap::without_held(s);
        let reads = soundcraft_mix::read_failures_by_source(&s);
        let mut meter = soundcraft_dsp::meter::LoudnessMeter::new(sample_rate.as_f64() as f32, channels);
        // The BS.1770 weights of the bounced format's speakers, the same rule the live meter uses. The
        // meter's own guess goes by channel count alone. Ambisonics has no speakers: all count 1.
        for (c, sp) in fmt.speakers().iter().enumerate().take(channels) {
            meter.set_channel_weight(c, soundcraft_mix::loudness_weight(*sp));
        }
        Ok(Bounce {
            session: soundcraft_mix::PreparedSendSession::owned(s),
            destination: path,
            requested_path,
            replace: false,
            write_roots: crate::file_access::current(),
            range: r,
            sample_rate,
            frames,
            source_frames,
            conversion,
            delivered_at: 0,
            bus,
            fold,
            normalize,
            loudness: None,
            measuring: normalize,
            gain_db: 0.0,
            outcome: None,
            render,
            alignment: soundcraft_mix::Alignment::default(),
            block: Vec::new(),
            done: 0,
            gain: 1.0,
            peak: 0.0,
            meter,
            enc: Some(enc),
            integer: opts.bit_depth != craft_audio::BitDepth::Float32,
            reads,
            failed_plugins: Vec::new(),
            missing_audio: Vec::new(),
            switched_off,
            failed: None,
            #[cfg(not(target_arch = "wasm32"))]
            background_publication: false,
            #[cfg(not(target_arch = "wasm32"))]
            publication: None,
        })
    }

    /// Normalizes to `target` instead of the peak: a first pass measures integrated loudness and
    /// true peak of the delivered samples, and the gain moves the loudness to the target, lowered
    /// if needed so the true peak stays at or under the ceiling (no limiter: nothing but the level
    /// changes). Call before the first step.
    pub fn with_loudness(mut self, target: LoudnessTarget) -> Self {
        if self.done == 0 && !self.normalize {
            self.loudness = Some(target);
            self.measuring = true;
        }
        self
    }

    /// Keeps the timing of the session `a` was taken from, for one with some of its tracks left out. Call before the
    /// first step.
    fn with_alignment(mut self, a: soundcraft_mix::Alignment) -> Self {
        self.alignment = a.clone();
        self.render.set_alignment(a);
        self
    }

    /// Names these plugins, by track, as the ones the file is without, for a session they were already taken out of.
    fn with_switched_off(mut self, plugins: Vec<(TrackId, String)>) -> Self {
        self.switched_off = plugins;
        self
    }

    pub fn sample_rate(&self) -> SampleRate {
        self.sample_rate
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    pub fn path(&self) -> &Path {
        &self.requested_path
    }

    pub fn range(&self) -> Range {
        self.range
    }

    /// The session as it was when the bounce started.
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// How far along the bounce is, from 0 to 1.
    pub fn progress(&self) -> f32 {
        let pass = (self.done as f64 / self.range.len().max(1) as f64).min(1.0) as f32;
        match (self.normalize || self.loudness.is_some(), self.measuring) {
            (false, _) => pass,
            (true, true) => pass / 2.0,
            (true, false) => 0.5 + pass / 2.0,
        }
    }

    /// Renders blocks until `more` returns false (at least one per call). Returns the finished
    /// bounce once its file is complete. After an error every later call returns that error.
    pub fn step(&mut self, more: impl FnMut() -> bool) -> Result<Option<Bounced>> {
        self.step_inner(more, None)
    }

    /// The desktop passes the live document at the publication boundary, not just the render
    /// snapshot. The host must keep media adoption and competing writes out until publication ends.
    pub fn step_for_live_session(&mut self, more: impl FnMut() -> bool, live: &Engine) -> Result<Option<Bounced>> {
        self.step_inner(more, Some(live))
    }

    fn step_inner(&mut self, more: impl FnMut() -> bool, live: Option<&Engine>) -> Result<Option<Bounced>> {
        if let Some(err) = &self.failed {
            return Err(err.clone());
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.is_publishing() {
            return if self.publication.as_ref().is_some_and(std::thread::JoinHandle::is_finished) {
                let out = self.wait_for_publication();
                if let Err(err) = &out {
                    self.failed = Some(err.clone());
                }
                out
            } else {
                Ok(None)
            };
        }
        let out = caught("file.bounce_mix", || self.render_blocks(more, live));
        if let Err(err) = &out {
            self.failed = Some(err.clone());
        }
        out
    }

    fn render_blocks(&mut self, mut more: impl FnMut() -> bool, live: Option<&Engine>) -> Result<Option<Bounced>> {
        loop {
            match self.render.next_block_prepared(&self.session) {
                Some((chunk, n)) => {
                    fill(&mut self.block, chunk, n, self.fold, if self.conversion.is_some() { 1.0 } else { self.gain });
                    if soundcraft_mix::read_failures_since(self.session.source(), self.render.rendered(), &self.reads) > 0 {
                        return Err(EngineError::Io(format!("{}: a streamed source could not be read", self.destination.display())));
                    }
                    self.done += n;
                    if let Some(conversion) = &mut self.conversion {
                        self.block = conversion.push(&self.block);
                        self.consume_delivery()?;
                    } else if self.measuring {
                        self.measure_block(n);
                    } else {
                        self.write_delivery_block(n)?;
                    }
                }
                None => {
                    if let Some(conversion) = &mut self.conversion {
                        self.block = conversion.finish();
                        self.consume_delivery()?;
                        let source_frames = self.source_frames.saturating_add(self.render.grown());
                        let frames =
                            soundcraft_dsp::offline::converted_len(source_frames as u64, self.session.sample_rate.hz(), self.sample_rate.hz());
                        if self.done != source_frames || usize::try_from(frames).ok() != Some(self.delivered_at) {
                            return Err(bounce_error("resampler did not deliver the planned frame count"));
                        }
                    }
                    note_failed_plugins(&mut self.failed_plugins, &self.session, &self.render.failed_plugins(&self.session));
                    // (without the latency flush past the end)
                    let start = self.render.rendered().start;
                    let range = Range::new(start, start.saturating_add(i64::try_from(self.source_frames).unwrap_or(i64::MAX)));
                    let heard = self.render.tracks_heard(&self.session);
                    self.missing_audio = missing_audio(&self.session, &heard, range);
                    self.switched_off.retain(|(track, _)| heard.contains(track));
                    if !self.measuring {
                        return self.finish(live);
                    }
                    self.gain = match self.loudness {
                        Some(t) => self.loudness_gain(t),
                        None if self.peak > 0.0 => soundcraft_dsp::db_to_gain(-0.1) / self.peak,
                        None => 1.0,
                    };
                    if self.normalize {
                        self.gain_db = soundcraft_dsp::gain_to_db(self.gain);
                    }
                    self.meter.reset();
                    self.peak = 0.0;
                    self.done = 0;
                    self.delivered_at = 0;
                    self.measuring = false;
                    self.render = soundcraft_mix::RangeRender::new(self.session.source(), self.bus, self.range, 1024);
                    self.render.set_alignment(self.alignment.clone());
                    if self.conversion.is_some() {
                        self.conversion = Some(soundcraft_dsp::offline::StreamResampler::new(
                            self.block.len(),
                            self.session.source().sample_rate.hz(),
                            self.sample_rate.hz(),
                        ));
                    }
                }
            }
            if !more() {
                return Ok(None);
            }
        }
    }

    /// What the first pass sees of one delivered block: its peak and, for a loudness target, the
    /// meter's input.
    fn measure_block(&mut self, n: usize) {
        self.peak = self.peak.max(soundcraft_dsp::offline::peak(&self.block));
        if self.loudness.is_some() && n != 0 {
            self.meter.process(&self.block, n);
        }
    }

    /// The gain that brings the measured loudness to `t`, held back by the true-peak ceiling.
    fn loudness_gain(&mut self, t: LoudnessTarget) -> f32 {
        // A range that ends on a transient has inter-sample peaks the meter reaches only with more
        // input: complete them before the ceiling uses the true peak (the reset after this pass
        // clears what the flush fed).
        self.meter.flush_true_peak();
        let (lufs, true_peak) = (self.meter.integrated_lufs(), self.meter.true_peak_db());
        if lufs <= soundcraft_dsp::MIN_DB {
            // Gating blocks are 400 ms long: a longer range with any sound had blocks to measure,
            // and all of them were under the absolute gate.
            let quiet = self.peak > 0.0 && i64::try_from(self.frames).unwrap_or(i64::MAX) >= self.sample_rate.samples(0.4);
            self.outcome = Some(if quiet { LoudnessOutcome::TooQuiet } else { LoudnessOutcome::Unmeasured });
            // Nothing to normalize, but the ceiling still holds: lower to it, never raise.
            self.gain_db = (t.true_peak_ceiling_db - true_peak).min(0.0);
            return soundcraft_dsp::db_to_gain(self.gain_db);
        }
        let mut gain_db = t.lufs - lufs;
        self.outcome = Some(LoudnessOutcome::Reached);
        if true_peak + gain_db > t.true_peak_ceiling_db {
            gain_db = t.true_peak_ceiling_db - true_peak;
            self.outcome = Some(LoudnessOutcome::CeilingHeld);
        }
        self.gain_db = gain_db;
        soundcraft_dsp::db_to_gain(gain_db)
    }

    fn consume_delivery(&mut self) -> Result<()> {
        let n = self.block.first().map_or(0, Vec::len);
        self.delivered_at += n;
        if self.measuring {
            self.measure_block(n);
        } else if n != 0 {
            for sample in self.block.iter_mut().flatten() {
                *sample *= self.gain;
            }
            self.write_delivery_block(n)?;
        }
        Ok(())
    }

    /// Renders the whole bounce (see [`Bounce::step`]).
    pub fn run(mut self) -> Result<Bounced> {
        loop {
            if let Some(done) = self.step(|| true)? {
                return Ok(done);
            }
            if self.is_publishing()
                && let Some(done) = self.wait_for_publication()?
            {
                return Ok(done);
            }
        }
    }

    /// Allow replacement only when the caller explicitly confirmed it.
    pub fn with_replace(mut self, replace: bool) -> Self {
        self.replace = replace;
        self
    }

    fn write_delivery_block(&mut self, n: usize) -> Result<()> {
        // Match the written PCM: integer output clips, while float keeps finite headroom.
        for v in self.block.iter_mut().flatten() {
            *v = if v.is_nan() {
                0.0
            } else if self.integer || v.is_infinite() {
                v.clamp(-1.0, 1.0)
            } else {
                *v
            };
        }
        self.peak = self.peak.max(soundcraft_dsp::offline::peak(&self.block));
        self.meter.process(&self.block, n);
        if let Some(enc) = &mut self.enc {
            enc.write(&self.block, n).map_err(|err| EngineError::Io(format!("{}: {err}", self.destination.display())))?;
        }
        Ok(())
    }

    /// Keep publication (including the FAT fallback copy and file sync) off the GUI thread.
    /// Rendering remains sliced on the calling thread. Headless callers retain synchronous finish.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_background_publication(mut self) -> Self {
        self.background_publication = true;
        self
    }

    #[cfg(target_arch = "wasm32")]
    pub fn with_background_publication(self) -> Self {
        self
    }

    /// Once the completed output is being published, cancellation cannot safely undo it.
    pub fn is_publishing(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.publication.is_some()
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }

    /// Wait only on shutdown, not during normal frame polling. An in-progress publication must
    /// not be detached from the app and outlive its owner.
    pub fn wait_for_publication(&mut self) -> Result<Option<Bounced>> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let result = self
                .publication
                .take()
                .map(|worker| worker.join().map_err(|_| bounce_error("bounce publication worker failed")).and_then(|result| result))
                .transpose();
            if let Err(err) = &result {
                self.failed = Some(err.clone());
            }
            result
        }
        #[cfg(target_arch = "wasm32")]
        {
            Ok(None)
        }
    }

    fn finish(&mut self, live: Option<&Engine>) -> Result<Option<Bounced>> {
        let mut missing_plugins = Vec::new();
        note_missing_plugins(&mut missing_plugins, &self.session, &self.render.missing_plugins(&self.session));
        // The second pass measures what was written: check it before calling the target reached.
        self.meter.flush_true_peak();
        let (lufs, true_peak) = (self.meter.integrated_lufs(), self.meter.true_peak_db());
        if let (Some(t), Some(LoudnessOutcome::Reached)) = (self.loudness, self.outcome)
            && (lufs <= soundcraft_dsp::MIN_DB || (lufs - t.lufs).abs() > LOUDNESS_TOLERANCE_LU)
        {
            self.outcome = Some(LoudnessOutcome::Missed);
        }
        // The gain comes from the first pass: a mix that renders louder the second time can still
        // go over the ceiling, and then no other outcome may say it held.
        if let Some(t) = self.loudness
            && true_peak > t.true_peak_ceiling_db + CEILING_TOLERANCE_DB
        {
            self.outcome = Some(LoudnessOutcome::CeilingExceeded);
        }
        let mut done = Bounced {
            bytes: 0,
            frames: if self.conversion.is_some() { self.delivered_at } else { self.done },
            peak_db: soundcraft_dsp::gain_to_db(self.peak),
            lufs,
            true_peak_db: true_peak,
            gain_db: self.gain_db,
            loudness: self.outcome,
            failed_plugins: std::mem::take(&mut self.failed_plugins),
            missing_plugins,
            missing_audio: std::mem::take(&mut self.missing_audio),
            left_out: std::mem::take(&mut self.switched_off).into_iter().map(|(_, name)| name).collect(),
        };
        let Some(enc) = self.enc.take() else { return Ok(Some(done)) };
        crate::file_access::check_write(&self.destination).map_err(EngineError::Io)?;
        let staged = crate::file_access::confine(self.write_roots.as_ref(), || {
            crate::file_access::check_write(&self.destination).map_err(EngineError::Io)?;
            if let Some(live) = live {
                if live.transport.recording {
                    return Err(EngineError::Disabled("file.bounce_mix".into(), "stop recording first".into()));
                }
                preflight_export_destination(live, "file.bounce_mix", &self.destination, self.replace)?;
            }
            if self.replace && bounce_targets_media(&self.session, &self.destination, None, true) {
                return Err(EngineError::BadParams("file.bounce_mix".into(), "choose a destination not used by session media".into()));
            }
            enc.finish().map_err(|err| EngineError::Io(format!("{}: {err}", self.destination.display())))
        })?;
        let destination = self.destination.clone();
        let replace = self.replace;
        let roots = self.write_roots.clone().or_else(crate::file_access::current);
        let session = Arc::clone(&self.session);
        let publish = move || {
            let complete = || {
                crate::file_access::check_write(&destination).map_err(EngineError::Io)?;
                // Recheck the media guard after handing off, rather than relying on the
                // result from before the worker was scheduled.
                if replace && bounce_targets_media(&session, &destination, None, true) {
                    return Err(EngineError::BadParams("file.bounce_mix".into(), "choose a destination not used by session media".into()));
                }
                done.bytes = staged.complete(&destination, replace)?;
                Ok(done)
            };
            // Carry the effective file-access scope explicitly to the new thread, including a
            // GUI caller's unconfined scope on an otherwise confined process.
            match roots {
                Some(roots) => crate::file_access::confine(Some(&roots), complete),
                None => crate::file_access::unconfined(complete),
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        if self.background_publication {
            self.publication = Some(
                std::thread::Builder::new()
                    .name("bounce-publication".into())
                    .spawn(publish)
                    .map_err(|err| EngineError::Io(format!("{}: {err}", self.destination.display())))?,
            );
            return Ok(None);
        }
        publish().map(Some)
    }
}

impl Drop for Bounce {
    fn drop(&mut self) {
        if let Err(err) = self.wait_for_publication() {
            log::warn!("bounce publication on close: {err}");
        }
    }
}

// Protect both the saved media name and the file a source was actually linked to.
fn bounce_targets_media(session: &Session, destination: &Path, original_document: Option<&Path>, replace: bool) -> bool {
    let matches = |media: &Path| bounce_media_matches(destination, media, replace);
    let document = session.folder.as_deref().unwrap_or(Path::new(".")).join("session.scraft");
    let saved_matches = |stored: &str| {
        !stored.is_empty()
            && std::iter::once(document.as_path()).chain(original_document).any(|base| stored_path(stored, base).is_ok_and(|path| matches(&path)))
    };
    session.sources.iter().any(|source| {
        saved_matches(&source.path)
            || source.reference.location.as_ref().is_some_and(|location| location.as_ref().is_ok_and(|path| matches(path)))
            || session.pool.get(source.id).and_then(|audio| soundcraft_mix::streamed(audio)).is_some_and(|stream| matches(stream.path()))
    }) || session.videos.iter().any(|video| saved_matches(&video.path))
}

/// The original document supplies the saved-media base after crash recovery; the session folder
/// can instead be the autosave folder. Check both before preparing a mix, stem or other audio export.
pub(crate) fn preflight_export_destination(e: &Engine, id: &str, path: &Path, replace: bool) -> Result<()> {
    preflight_destination(e.session(), e.path.as_deref().map(Path::new), id, path, replace)
}

/// [`preflight_export_destination`] for the session opened from `original_document`.
fn preflight_destination(s: &Session, original_document: Option<&Path>, id: &str, path: &Path, replace: bool) -> Result<()> {
    crate::file_access::check_write(path).map_err(EngineError::Io)?;
    if !cfg!(target_arch = "wasm32") {
        if original_document.is_some_and(|open| same_save_destination(open, path)) {
            return Err(EngineError::BadParams(id.into(), "choose a destination other than the open session".into()));
        }
        if bounce_targets_media(s, path, original_document, replace) {
            return Err(EngineError::BadParams(id.into(), "choose a destination not used by session media".into()));
        }
        if !replace && writable_entry_found(path) {
            return Err(EngineError::Io(format!("{}: {}", path.display(), std::io::Error::from(std::io::ErrorKind::AlreadyExists))));
        }
    }
    Ok(())
}

/// Whether a bounce replacing `destination` could change the file at `media`, compared as the
/// session-media guard compares them. For a host's files that aren't in the session yet.
pub fn same_bounce_file(destination: &Path, media: &Path) -> bool {
    bounce_media_matches(destination, media, true)
}

// Compare the existing target, or its parent and leaf when the leaf is missing.
fn bounce_media_matches(destination: &Path, media: &Path, replace: bool) -> bool {
    // Reserve the stored spelling even when the file is absent. Conservatively reserve
    // ASCII case variants as well, without looking up files unrelated to the destination.
    let destination = std::path::absolute(destination).unwrap_or_else(|_| destination.to_path_buf());
    let media = std::path::absolute(media).unwrap_or_else(|_| media.to_path_buf());
    let same_leaf = destination.file_name().zip(media.file_name()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
    if destination == media || (same_leaf && destination.parent() == media.parent()) {
        return true;
    }
    if let Some(roots) = crate::file_access::current() {
        let within_read_root = roots.is_local() || roots.read_folders().any(|root| media.starts_with(root));
        if !within_read_root || crate::file_access::check_read(&media).is_err() {
            // No-clobber publication needs no inspection of an unrelated inaccessible
            // source, but explicit replacement must not depend on an unverified comparison.
            return replace;
        }
    }
    same_path(&destination, &media) || (same_leaf && destination.parent().zip(media.parent()).is_some_and(|(a, b)| same_path(a, b)))
}

/// A native bounce owns an exclusive temporary file and its private directory. Neither a
/// failed constructor nor cancellation unlinks a predictable path in the destination folder.
enum Out {
    #[cfg(any(unix, windows))]
    File(std::io::BufWriter<tempfile::NamedTempFile>, tempfile::TempDir),
    #[cfg(not(any(unix, windows)))]
    Memory(std::io::Cursor<Vec<u8>>),
}

impl Out {
    fn create(path: &Path) -> std::io::Result<Out> {
        #[cfg(any(unix, windows))]
        {
            let parent = path.parent().unwrap_or(Path::new("."));
            let mut builder = tempfile::Builder::new();
            builder.prefix(".soundcraft-bounce-");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                builder.permissions(std::fs::Permissions::from_mode(0o700));
            }
            let dir = builder.tempdir_in(parent)?;
            // Staging remains private because the containing directory is private and unique, so a
            // fixed name in it is safe. Opened like any new file, it gets the normal creation mode
            // (filtered by umask), which it keeps at publication.
            let staged = dir.path().join("bounce");
            let staged = tempfile::TempPath::try_from_path(staged)?;
            let opened = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&staged)?;
            let file = tempfile::NamedTempFile::from_parts(opened, staged);
            crate::file_access::check_write(file.path()).map_err(std::io::Error::other)?;
            Ok(Out::File(std::io::BufWriter::with_capacity(1 << 20, file), dir))
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = path;
            Ok(Out::Memory(std::io::Cursor::new(Vec::new())))
        }
    }

    fn complete(self, path: &Path, replace: bool) -> Result<u64> {
        #[cfg(any(unix, windows))]
        let result = match self {
            #[cfg(any(unix, windows))]
            Out::File(out, _dir) => (|| -> std::io::Result<u64> {
                let file = out.into_inner().map_err(|err| err.into_error())?;
                crate::file_access::check_write(file.path()).map_err(std::io::Error::other)?;
                craft_atomic::sync_file(file.as_file())?;
                let len = file.as_file().metadata()?.len();
                if replace {
                    readonly_target(path)?;
                    file.persist(path)?;
                } else {
                    publish_new_bounce(file, path, len)?;
                }
                sync_dir(path.parent().unwrap_or(Path::new(".")));
                Ok(len)
            })(),
        };
        #[cfg(any(unix, windows))]
        {
            result.map_err(|err| EngineError::Io(format!("{}: {err}", path.display())))
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = replace;
            let Out::Memory(m) = self;
            let bytes = m.into_inner();
            write_file(&path.to_string_lossy(), &bytes)?;
            Ok(bytes.len() as u64)
        }
    }
}

/// Prefer an atomic no-replace publish. Some FAT-family filesystems do not support
/// either exclusive rename or hard links. On those volumes, copy the already-complete
/// staged bytes into a newly and exclusively created file, never rename over a reservation.
#[cfg(unix)]
fn publish_new_file(file: tempfile::NamedTempFile, path: &Path, len: u64, private: bool, what: &str) -> std::io::Result<()> {
    match file.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(mut err) if no_replace_unsupported(&err.error) => {
            use std::io::{Seek, SeekFrom};
            // The source is our own private staged output, accessed through its open handle.
            err.file.as_file_mut().seek(SeekFrom::Start(0))?;
            copy_new_file(err.file.as_file_mut(), path, len, private, what)
        }
        Err(err) => Err(err.error),
    }
}

/// On Windows publication renames the staged file, so close its handle first: the staging
/// handle allows no sharing while it is written. There is no copy fallback on Windows.
#[cfg(windows)]
fn publish_new_file(file: tempfile::NamedTempFile, path: &Path, len: u64, private: bool, what: &str) -> std::io::Result<()> {
    let _ = (len, private, what);
    let staged = file.into_temp_path();
    match staged.persist_noclobber(path) {
        Ok(()) => Ok(()),
        Err(err) => Err(err.error),
    }
}

#[cfg(any(unix, windows))]
fn publish_new_bounce(file: tempfile::NamedTempFile, path: &Path, len: u64) -> std::io::Result<()> {
    publish_new_file(file, path, len, false, "bounce")
}

/// On macOS ENOTSUP and EOPNOTSUPP are distinct, and std::io::ErrorKind does
/// not necessarily classify both as Unsupported. Match the native errors, not text.
#[cfg(unix)]
fn no_replace_unsupported(error: &std::io::Error) -> bool {
    use rustix::io::Errno;
    error.kind() == std::io::ErrorKind::Unsupported
        || Errno::from_io_error(error).is_some_and(|code| code == Errno::NOTSUP || code == Errno::OPNOTSUPP || code == Errno::NOSYS)
}

/// The exclusive open is the only operation on the destination name. If another process
/// creates or replaces that name, we never open its file for writing or unlink it by path.
/// Unlike atomic publication, the destination is visible while copying. A failed transfer
/// is explicitly reported and may leave an incomplete new file; it is not safe to delete
/// that name automatically because another process may have replaced it in the meantime.
/// `private` keeps owner-only mode for an export new file, as [`write_file`] makes it.
#[cfg(unix)]
fn copy_new_file(source: &mut impl std::io::Read, path: &Path, len: u64, private: bool, what: &str) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt as _;
    crate::file_access::check_write(path).map_err(std::io::Error::other)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    if private {
        options.mode(0o600);
    }
    let mut output = options.open(path)?;
    let copied = (|| {
        let written = std::io::copy(source, &mut output)?;
        if written != len {
            return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, format!("staged {what} length changed")));
        }
        craft_atomic::sync_file(&output)?;
        if output.metadata()?.len() != len {
            return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, format!("{what} length changed while it was copied")));
        }
        check_copied_destination(&output, path)
    })();
    copied.map_err(|err| std::io::Error::new(err.kind(), format!("{what} copy failed; the new destination may be incomplete or changed: {err}")))
}

/// The destination path must still name the file the fallback copied into. Another writer with
/// leave in the folder may have removed or replaced the name while the copy ran; the bytes then
/// went to an unnamed file and success would point automation at the wrong one.
#[cfg(unix)]
fn check_copied_destination(output: &std::fs::File, path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt as _;
    let written = output.metadata()?;
    let named = match std::fs::symlink_metadata(path) {
        Ok(named) => named,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(std::io::Error::other("the new destination disappeared while it was being copied"));
        }
        Err(err) => return Err(err),
    };
    if (named.dev(), named.ino()) != (written.dev(), written.ino()) {
        return Err(std::io::Error::other("the new destination was replaced while it was being copied"));
    }
    Ok(())
}

#[cfg(all(test, unix))]
fn copy_new_bounce(source: &mut impl std::io::Read, path: &Path, len: u64) -> std::io::Result<()> {
    copy_new_file(source, path, len, false, "bounce")
}

#[cfg(all(test, unix))]
mod bounce_publication_tests {
    use super::*;

    /// A group that can't be kept only matters when it could do something the others can't.
    #[test]
    fn a_group_with_no_more_access_than_others_may_be_dropped() {
        assert!(!group_has_more_than_others(0o644));
        assert!(!group_has_more_than_others(0o600));
        assert!(!group_has_more_than_others(0o666));
        assert!(group_has_more_than_others(0o664));
        assert!(group_has_more_than_others(0o640));
        assert!(group_has_more_than_others(0o660));
    }
    /// A file of another account that is replaced keeps that account as its owner where the exporting
    /// account may give files away. Only such an account (root) can make one to test with.
    #[test]
    fn replacing_another_accounts_file_keeps_its_owner_where_it_can() {
        use std::os::unix::fs::MetadataExt as _;
        let tmp = tempfile::tempdir().unwrap();
        // A folder made here is this account's.
        if std::fs::metadata(tmp.path()).unwrap().uid() != 0 {
            return;
        }
        let path = tmp.path().join("theirs.scgrp");
        std::fs::write(&path, b"old group").unwrap();
        std::os::unix::fs::chown(&path, Some(65534), Some(65534)).unwrap();
        let before = std::fs::metadata(&path).unwrap();
        let result = write_file(path.to_str().unwrap(), b"new");
        let after = std::fs::metadata(&path).unwrap();
        assert_eq!((after.uid(), after.gid()), (65534, 65534));
        if result.is_err() {
            assert_eq!(std::fs::read(&path).unwrap(), b"old group");
            assert_eq!(after.ino(), before.ino());
        } else {
            assert_eq!(std::fs::read(&path).unwrap(), b"new");
        }
    }

    /// A copy beside a file that belongs to another account is not one this account's save kept: it
    /// is refused and left as it is, as is the file. Only root can give the copy to another account.
    #[test]
    fn a_saving_copy_of_another_account_is_refused_and_left() {
        use std::os::unix::fs::MetadataExt as _;
        let tmp = tempfile::tempdir().unwrap();
        // A folder made here is this account's.
        if std::fs::metadata(tmp.path()).unwrap().uid() != 0 {
            return;
        }
        let path = tmp.path().join("drums.scgrp");
        std::fs::write(&path, "the old").unwrap();
        let m = std::fs::metadata(&path).unwrap();
        let record = encode_saving_copy(m.dev(), m.ino(), b"the old group", b"a new group");
        let backup = saving_backup(&path);
        std::fs::write(&backup, &record).unwrap();
        check_in_place_target(&path).unwrap();
        std::os::unix::fs::chown(&backup, Some(65534), Some(65534)).unwrap();
        assert!(check_in_place_target(&path).is_err());
        assert!(recover_interrupted_save(path.to_str().unwrap()).is_err());
        assert_eq!(std::fs::read(&backup).unwrap(), record);
        assert_eq!(std::fs::read(&path).unwrap(), b"the old");
    }

    /// A copy kept for the very file under the name still guards it, as one an older version makes while it writes the
    /// file just put there. One kept for another file is removed, but not while a save holds the file under the name:
    /// that save may be putting its own copy there.
    #[test]
    fn only_a_copy_kept_for_another_file_is_discarded() {
        use std::os::unix::fs::MetadataExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("vox.json");
        std::fs::write(&path, b"new").unwrap();
        let now = std::fs::metadata(&path).unwrap();
        for (ino, kept) in [(now.ino(), true), (now.ino().wrapping_add(1), false)] {
            std::fs::write(saving_backup(&path), encode_saving_copy(now.dev(), ino, b"old", b"new")).unwrap();
            discard_saving_copy(&path).unwrap();
            assert_eq!(saving_backup(&path).exists(), kept);
        }
        let save = std::fs::File::open(&path).unwrap();
        save.try_lock().unwrap();
        std::fs::write(saving_backup(&path), encode_saving_copy(now.dev(), now.ino().wrapping_add(1), b"old", b"new")).unwrap();
        discard_saving_copy(&path).unwrap();
        assert!(saving_backup(&path).exists());
    }

    /// An export that writes other files first learns beforehand what the in-place writer refuses:
    /// a file it may not read, a copy beside it that is no copy of a save. Nothing is changed.
    #[test]
    fn the_in_place_check_refuses_what_the_writer_refuses_and_changes_nothing() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let path = dir.join("drums.scgrp");
        std::fs::write(&path, "the old group").unwrap();
        check_in_place_target(&path).unwrap();
        let backup = saving_backup(&path);
        // A copy that is whole is no reason to refuse; it stays for the save to settle.
        let m = std::fs::metadata(&path).unwrap();
        let record = encode_saving_copy(m.dev(), m.ino(), b"the old group", b"a new group");
        std::fs::write(&backup, &record).unwrap();
        check_in_place_target(&path).unwrap();
        assert_eq!(std::fs::read(&backup).unwrap(), record);
        // A file of the user's under that name, a folder, or a second name of the copy.
        std::fs::write(&backup, "mine").unwrap();
        assert!(check_in_place_target(&path).is_err());
        assert_eq!(std::fs::read(&backup).unwrap(), b"mine");
        std::fs::remove_file(&backup).unwrap();
        std::fs::create_dir(&backup).unwrap();
        assert!(check_in_place_target(&path).is_err());
        std::fs::remove_dir(&backup).unwrap();
        std::fs::write(dir.join("other"), &record).unwrap();
        std::fs::hard_link(dir.join("other"), &backup).unwrap();
        assert!(check_in_place_target(&path).is_err());
        std::fs::remove_file(&backup).unwrap();
        // A copy that others may write is not the private one a save kept, unless they may write the file
        // too, as on a volume that reports one mode for every file.
        let mode = |p: &Path, m| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
        mode(&path, 0o600);
        std::fs::write(&backup, &record).unwrap();
        for others in [0o620, 0o602] {
            mode(&backup, others);
            assert!(check_in_place_target(&path).is_err());
            assert!(recover_interrupted_save(&path).is_err());
        }
        assert_eq!(std::fs::read(&backup).unwrap(), record);
        mode(&path, 0o666);
        mode(&backup, 0o666);
        check_in_place_target(&path).unwrap();
        std::fs::remove_file(&backup).unwrap();
        // Written but not read: the writer opens the file for both.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o200)).unwrap();
        if std::fs::File::open(&path).is_err() {
            assert!(check_in_place_target(&path).is_err());
        }
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"the old group");
    }

    /// Asking beforehand whether a file can be replaced leaves it as it was, with nothing beside it.
    #[test]
    fn the_export_check_leaves_nothing_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("drums.scgrp");
        std::fs::write(&path, "the old group").unwrap();
        check_export_target(path.to_str().unwrap()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"the old group");
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
    }

    #[test]
    fn fallback_only_for_unsupported_no_replace_operation() {
        use rustix::io::Errno;
        for errno in [Errno::NOTSUP, Errno::OPNOTSUPP, Errno::NOSYS] {
            assert!(no_replace_unsupported(&errno.into()), "{errno:?}");
        }
        for errno in [Errno::EXIST, Errno::PERM, Errno::IO, Errno::NOSPC] {
            assert!(!no_replace_unsupported(&errno.into()), "{errno:?}");
        }
    }

    #[test]
    fn exclusive_bounce_copy_preserves_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Mix.wav");
        std::fs::write(&path, b"original audio").unwrap();
        let mut source = &b"completed bounce"[..];
        let len = source.len() as u64;
        let err = copy_new_bounce(&mut source, &path, len).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&path).unwrap(), b"original audio");
    }

    #[test]
    fn exclusive_bounce_copy_delivers_full_bytes_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Mix.wav");
        let bytes = vec![0x5a; 1024 * 1024 + 17];
        copy_new_bounce(&mut bytes.as_slice(), &path, bytes.len() as u64).unwrap();
        assert!(copy_new_bounce(&mut &b"second"[..], &path, 6).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn step_polls_a_blocked_publication_without_waiting_for_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Mix.wav");
        let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        let mut job =
            Bounce::new(Arc::new(crate::Engine::default().session().clone()), &path, Range::new(0, 1024), &opts, None, false, false).unwrap();
        // Keep a real exclusive copy blocked until step returns. A broken blocking poll would
        // time out with an error rather than hanging the suite indefinitely.
        let (release, gate) = std::sync::mpsc::channel();
        let output = path.clone();
        job.publication = Some(std::thread::spawn(move || {
            gate.recv_timeout(std::time::Duration::from_secs(5)).map_err(|err| bounce_error(&err.to_string()))?;
            copy_new_bounce(&mut &b"completed mix"[..], &output, 13).map_err(|err| EngineError::Io(err.to_string()))?;
            Ok(Bounced {
                bytes: 13,
                frames: 0,
                peak_db: 0.0,
                lufs: 0.0,
                true_peak_db: 0.0,
                gain_db: 0.0,
                loudness: None,
                failed_plugins: Vec::new(),
                missing_plugins: Vec::new(),
                missing_audio: Vec::new(),
                left_out: BTreeSet::new(),
            })
        }));
        assert!(job.step(|| false).unwrap().is_none());
        assert!(job.is_publishing());
        assert!(!path.exists());
        release.send(()).unwrap();
        assert_eq!(job.wait_for_publication().unwrap().unwrap().bytes, 13);
        assert_eq!(std::fs::read(path).unwrap(), b"completed mix");
    }

    #[test]
    fn background_publication_error_is_returned_and_leaves_existing_file_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Mix.wav");
        let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        let mut job = Bounce::new(Arc::new(crate::Engine::default().session().clone()), &path, Range::new(0, 1024), &opts, None, false, false)
            .unwrap()
            .with_background_publication();
        std::fs::write(&path, b"other writer").unwrap();
        // Rendering can finish while publication remains in flight, not report a false success.
        assert!(job.step(|| true).unwrap().is_none());
        assert!(job.is_publishing());
        while job.publication.as_ref().is_some_and(|worker| !worker.is_finished()) {
            std::thread::yield_now();
        }
        let err = job.step(|| true).unwrap_err();
        assert_eq!(job.step(|| true).unwrap_err().to_string(), err.to_string());
        assert_eq!(std::fs::read(path).unwrap(), b"other writer");
    }

    #[test]
    fn explicit_wait_preserves_publication_failure_for_later_steps() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Mix.wav");
        let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        let mut job = Bounce::new(Arc::new(crate::Engine::default().session().clone()), &path, Range::new(0, 1024), &opts, None, false, false)
            .unwrap()
            .with_background_publication();
        std::fs::write(&path, b"other writer").unwrap();
        assert!(job.step(|| true).unwrap().is_none());
        let err = job.wait_for_publication().unwrap_err();
        assert_eq!(job.step(|| true).unwrap_err().to_string(), err.to_string());
        assert_eq!(std::fs::read(path).unwrap(), b"other writer");
    }

    #[test]
    fn run_with_background_publication_waits_for_the_result() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Mix.wav");
        let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        let job = Bounce::new(Arc::new(crate::Engine::default().session().clone()), &path, Range::new(0, 1024), &opts, None, false, false)
            .unwrap()
            .with_background_publication();
        let done = job.run().unwrap();
        assert!(done.bytes > 0);
        assert_eq!(done.bytes, std::fs::metadata(path).unwrap().len());
    }

    #[test]
    fn exclusive_bounce_copy_reports_an_incomplete_transfer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Mix.wav");
        let err = copy_new_bounce(&mut &b"short"[..], &path, 20).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
        assert!(err.to_string().contains("may be incomplete"));
        assert_eq!(std::fs::read(&path).unwrap(), b"short");
    }

    #[test]
    fn exclusive_export_copy_creates_a_private_file_and_preserves_an_existing_one() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ltc.wav");
        let bytes = b"completed export";
        std::fs::write(&path, b"original audio").unwrap();
        let mut source = &bytes[..];
        assert!(copy_new_file(&mut source, &path, bytes.len() as u64, true, "export").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"original audio");
        std::fs::remove_file(&path).unwrap();
        copy_new_file(&mut &bytes[..], &path, bytes.len() as u64, true, "export").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    }

    #[test]
    fn exclusive_export_copy_reads_the_staged_handle_used_for_new_exports() {
        use std::io::{Seek as _, SeekFrom};
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ltc.wav");
        let bytes = b"completed export";
        let (tmp, f) = new_beside_read_write(&path).unwrap();
        let mut staged = tempfile::NamedTempFile::from_parts(f, tempfile::TempPath::try_from_path(tmp).unwrap());
        std::io::Write::write_all(staged.as_file_mut(), bytes).unwrap();
        craft_atomic::sync_file(staged.as_file()).unwrap();
        staged.as_file_mut().seek(SeekFrom::Start(0)).unwrap();
        copy_new_file(staged.as_file_mut(), &path, bytes.len() as u64, true, "export").unwrap();
        drop(staged);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "no temporary file is left");
    }

    #[test]
    fn exclusive_export_copy_reports_a_destination_replaced_during_copy() {
        struct Replaced {
            path: std::path::PathBuf,
            bytes: &'static [u8],
            at: usize,
            replaced: bool,
        }
        impl std::io::Read for Replaced {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if !self.replaced {
                    self.replaced = true;
                    std::fs::remove_file(&self.path)?;
                    std::fs::write(&self.path, b"someone else's")?;
                }
                let left = &self.bytes[self.at..];
                let n = left.len().min(buf.len());
                buf[..n].copy_from_slice(&left[..n]);
                self.at += n;
                Ok(n)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ltc.wav");
        let bytes = b"completed export";
        let mut source = Replaced { path: path.clone(), bytes, at: 0, replaced: false };
        let err = copy_new_file(&mut source, &path, bytes.len() as u64, true, "export").unwrap_err();
        assert!(err.to_string().contains("replaced while it was being copied"), "{err}");
        assert_eq!(std::fs::read(&path).unwrap(), b"someone else's");
    }

    #[test]
    fn exclusive_export_copy_reports_a_destination_removed_during_copy() {
        struct Removed {
            path: std::path::PathBuf,
            bytes: &'static [u8],
            at: usize,
            removed: bool,
        }
        impl std::io::Read for Removed {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if !self.removed {
                    self.removed = true;
                    std::fs::remove_file(&self.path)?;
                }
                let left = &self.bytes[self.at..];
                let n = left.len().min(buf.len());
                buf[..n].copy_from_slice(&left[..n]);
                self.at += n;
                Ok(n)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ltc.wav");
        let bytes = b"completed export";
        let mut source = Removed { path: path.clone(), bytes, at: 0, removed: false };
        let err = copy_new_file(&mut source, &path, bytes.len() as u64, true, "export").unwrap_err();
        assert!(err.to_string().contains("disappeared while it was being copied"), "{err}");
        assert!(!path.exists());
    }

    #[test]
    fn exclusive_export_copy_reports_a_destination_shortened_during_copy() {
        struct Shortened {
            path: std::path::PathBuf,
            bytes: &'static [u8],
            at: usize,
            shortened: bool,
        }
        impl std::io::Read for Shortened {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let left = &self.bytes[self.at..];
                if left.is_empty() {
                    if !self.shortened {
                        self.shortened = true;
                        let file = std::fs::OpenOptions::new().write(true).open(&self.path)?;
                        file.set_len(2)?;
                    }
                    return Ok(0);
                }
                let n = left.len().min(buf.len());
                buf[..n].copy_from_slice(&left[..n]);
                self.at += n;
                Ok(n)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ltc.wav");
        let bytes = b"completed export";
        let mut source = Shortened { path: path.clone(), bytes, at: 0, shortened: false };
        let err = copy_new_file(&mut source, &path, bytes.len() as u64, true, "export").unwrap_err();
        assert!(err.to_string().contains("length changed while it was copied"), "{err}");
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 2);
    }
}

impl std::io::Write for Out {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            #[cfg(any(unix, windows))]
            Out::File(f, _) => f.write(buf),
            #[cfg(not(any(unix, windows)))]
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
            #[cfg(any(unix, windows))]
            Out::File(f, _) => f.flush(),
            #[cfg(not(any(unix, windows)))]
            Out::Memory(_) => Ok(()),
        }
    }
}

impl std::io::Seek for Out {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        match self {
            #[cfg(any(unix, windows))]
            Out::File(f, _) => f.seek(pos),
            #[cfg(not(any(unix, windows)))]
            Out::Memory(m) => m.seek(pos),
        }
    }
}

const MAX_BOUNCE_SECS: f64 = 4.0 * 3600.0;

// A literal range can bypass the command parser. A parsed start plus length
// can also exceed the timeline even when each value is in bounds.
fn check_bounce_window(command: &str, r: Range) -> Result<()> {
    if r.start < -soundcraft_time::MAX_POSITION || r.end > soundcraft_time::MAX_POSITION || r.end < r.start {
        return Err(EngineError::BadParams(
            command.into(),
            "the bounce range is outside the supported timeline or has its end before its start".into(),
        ));
    }
    Ok(())
}

fn bounce_plan(s: &Session, r: Range, fold: bool, bus: Option<BusId>, rate: SampleRate) -> Result<(usize, usize, usize)> {
    if rate == s.sample_rate {
        // The original streaming constructor also permits an empty render. Keep its behavior
        // independent of the stricter, explicitly selected delivery-buffer plan below.
        if r.len() > s.sample_rate.samples(MAX_BOUNCE_SECS) {
            return Err(bounce_error("bounces are limited to 4 hours"));
        }
        let (_, channels, _) = bounce_layout(s, bus, fold);
        let frames = usize::try_from(r.len()).unwrap_or(0);
        return Ok((frames, frames, channels));
    }
    // Session deserialization can supply the private rate wrapper without calling its constructor.
    if SampleRate::new(s.sample_rate.hz()).is_err() || SampleRate::new(rate.hz()).is_err() {
        return Err(bounce_error("session and delivery sample rates must be within 8000..768000 Hz"));
    }
    let length =
        r.end.checked_sub(r.start).filter(|len| *len > 0).ok_or_else(|| bounce_error("bounce range must have a positive, non-overflowing length"))?;
    if length > s.sample_rate.samples(4.0 * 3600.0) {
        return Err(bounce_error("bounces are limited to 4 hours"));
    }
    let render_channels = match bus {
        Some(id) => s.bus(id).ok_or_else(|| bounce_error("unknown bounce bus"))?.format.channels(),
        None => {
            if s.outputs.first().is_some_and(|output| output.format.channels() > soundcraft_mix::MAX_MAIN_CHANNELS) {
                return Err(bounce_error("the main output carries at most 16 channels; bounce a bus of this format instead"));
            }
            soundcraft_mix::main_channels(s)
        }
    };
    let source_frames = usize::try_from(length).map_err(|_| bounce_error("bounce source length exceeds platform limits"))?;
    let channels = if fold && render_channels > 2 { 2 } else { render_channels };
    // The resampler's own length, so the planned count is the one it delivers.
    let frames = soundcraft_dsp::offline::converted_len(source_frames as u64, s.sample_rate.hz(), rate.hz());
    let frames = usize::try_from(frames).map_err(|_| bounce_error("bounce output length exceeds platform limits"))?;
    if frames == 0 {
        return Err(bounce_error("bounce converts to zero output frames; select a longer range"));
    }
    Ok((source_frames, frames, channels))
}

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

/// Runs `f`, with a panic in it as the error [`Engine::execute`] makes of one: a host steps a bounce outside that, and one
/// left half-rendered must not go on to write its file.
pub(crate) fn caught<T>(id: &str, f: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|p| Err(EngineError::Internal(id.into(), crate::panic_message(&*p))))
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

/// Command ID for bulk file export, shared by non-UI dispatchers.
pub const BOUNCE_STEMS_ID: &str = "file.bounce_stems";
/// Whether the mix may still play a send of the muted track `t` from `start` on: one before the fader that is on at
/// some point and turned up at some point, there or by automation, into a bus the mix can hear. Only a
/// first look, before [`plays_sound`]: the two may never be so at the same time, or only after what is bounced.
fn may_send_while_muted(s: &Session, t: &soundcraft_model::Track, start: Samples) -> bool {
    use soundcraft_model::{AutoParam, Route};
    let lane = |param| t.lane(&param).filter(|l| t.mixer.automation_mode.reads() && !l.points.is_empty());
    t.mixer.sends.iter().zip(0u8..).any(|(send, slot)| {
        let Some(send) = send.as_ref().filter(|send| send.pre_fader) else { return false };
        let Route::Bus(bus) = send.target else { return false };
        // The mixer doesn't follow a send's mute automation from or to an ambisonic format.
        let ambisonic = t.format.is_ambisonic() || s.bus(bus).is_some_and(|b| b.format.is_ambisonic());
        let mute = lane(AutoParam::SendMute(slot)).filter(|_| !ambisonic);
        let level = lane(AutoParam::SendLevel(slot));
        // Between two points a mute stays as it is and a level only rises or falls: the start and the points after it
        // show all there is.
        let ever = |l: &soundcraft_model::AutomationLane, base: f32, is: fn(f32) -> bool| {
            is(l.value_at(start, base)) || l.points.iter().any(|p| p.at >= start && is(p.value))
        };
        let up: fn(f32) -> bool = |db| soundcraft_dsp::db_to_gain(db) > 0.0;
        let heard = |o: &soundcraft_model::Track| soundcraft_mix::plays_its_bus(o) && !o.inactive && o.mixer.input == send.target;
        mute.map_or(!send.mute, |l| ever(l, 0.0, |v| v < 0.5))
            && level.map_or_else(|| up(send.level_db), |l| ever(l, send.level_db, up))
            && s.tracks.iter().any(heard)
    })
}

/// Whether the main mix of `s`, in time with `alignment`, plays anything at all over `r`. Renders it up to the first
/// sound. A part that can't be read plays as silence, so silence with a failed read is an error, which names `stem`.
/// Silence for want of a missing file or of a plugin that could not be loaded or dropped out is noted in `out`, as there is no stem to name
/// them with.
fn plays_sound(
    s: &Session,
    r: Range,
    alignment: soundcraft_mix::Alignment,
    stem: &str,
    switched_off: &[(TrackId, String)],
    out: &mut Stems,
) -> Result<bool> {
    let before = soundcraft_mix::read_failures_by_source(s);
    let mut render = soundcraft_mix::RangeRender::new(s, None, r, 1024);
    render.set_alignment(alignment);
    while let Some((block, n)) = render.next_block(s) {
        if block.iter().any(|c| c.iter().take(n).any(|v| *v != 0.0)) {
            return Ok(true);
        }
    }
    if soundcraft_mix::read_failures_since(s, render.rendered(), &before) > 0 {
        return Err(EngineError::Io(format!("{stem}: a streamed source could not be read")));
    }
    note_failed_plugins(&mut out.failed_plugins, s, &render.failed_plugins(s));
    note_missing_plugins(&mut out.missing_plugins, s, &render.missing_plugins(s));
    let heard = render.tracks_heard(s);
    out.note_missing_audio(missing_audio(s, &heard, r));
    out.left_out.extend(switched_off.iter().filter(|(track, _)| heard.contains(track)).map(|(_, name)| name.clone()));
    Ok(false)
}

/// How the system identifies the file at `path`: the same whichever of the file's names is asked for, and `None` when
/// there is no such file. Compare two right away: some disks give a file a new number after a while.
#[cfg(unix)]
fn file_id(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

#[cfg(not(unix))]
fn file_id(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok()
}

/// The session a stem of track `id` over `r` is rendered from: `id` soloed, with the auxes and folders it goes through.
fn stem_session(s: &Session, id: TrackId, r: Range) -> Session {
    let mut solo = s.clone();
    // A stem is the solo heard in place: in AFL or PFL a solo would mute nothing.
    solo.edit.solo_mode = "sip".into();
    crate::cmd::more_util::set_text(&mut solo.edit, soundcraft_mix::AFL_PFL_PATH_KEY, None);
    let behind = soundcraft_mix::returns_behind(s, id, r);
    for t in &mut solo.tracks {
        t.mixer.solo = t.id == id;
        // Solo Safe keeps a return in the stem of what feeds it. Another track that is Solo Safe has a stem of its own.
        // A solo reaches only the first aux behind a track. The ones after it belong to the stem, too.
        t.mixer.solo_safe = behind.contains(&t.id) || t.mixer.solo_safe && matches!(t.kind, TrackKind::Aux | TrackKind::Folder);
        // Keep monitored returns, but do not let an unused bus route pass clips through the solo.
        if matches!(t.kind, TrackKind::Audio | TrackKind::Instrument | TrackKind::Midi) && !soundcraft_mix::plays_its_bus(t) {
            t.mixer.input = soundcraft_model::Route::None;
        }
    }
    // A pre-fader send keeps sending when its track is soloed out, so another track's
    // send would put its signal into this stem through a shared return. Clearing the
    // slots (rather than muting them) cannot be undone by a send-mute lane. An aux or
    // folder the solo leaves sounding (fed by the stem's track, or Solo Safe) is the
    // stem's own effects chain and keeps its sends; one the solo mutes is cleared too,
    // as it can make sound of its own.
    let muted: Vec<bool> = solo.tracks.iter().map(|t| soundcraft_mix::solo_mutes(&solo, t)).collect();
    for (t, muted) in solo.tracks.iter_mut().zip(muted).filter(|(t, _)| t.id != id) {
        let plays = matches!(t.kind, TrackKind::Audio | TrackKind::Instrument | TrackKind::Midi);
        let returns = matches!(t.kind, TrackKind::Aux | TrackKind::Folder);
        if (plays && !soundcraft_mix::plays_its_bus(t)) || ((returns || soundcraft_mix::plays_its_bus(t)) && muted) {
            t.mixer.sends.iter_mut().for_each(|slot| *slot = None);
        }
        // Muted and sending nothing, it can't be heard: none of its plugins are made. With every track's plugins made
        // for every stem, a big session made hundreds of copies. The track stays, as what it plays onto still waits for
        // it. Without delay compensation it is as late as its plugins make it, so there it keeps them.
        if (plays || returns) && muted && s.edit.delay_compensation {
            t.instrument = None;
            t.mixer.inserts.iter_mut().for_each(|slot| *slot = None);
        }
    }
    solo
}

/// Bounce one file per audio/instrument track (each soloed, so its sends and auxes are included)
/// into `dir`. A muted track gets one only when the mix still plays its pre-fader sends, holding
/// just those. Returns the written paths.
pub fn bounce_stems(e: &Engine, dir: &str, r: Range, opts: &EncodeOptions) -> Result<Vec<String>> {
    bounce_stems_with(e, dir, r, opts, false).map(|stems| stems.files)
}

/// The files of [`bounce_stems_with`], and what is missing from them.
#[derive(Debug, Default)]
pub struct Stems {
    pub files: Vec<String>,
    /// The plugins missing from part of a stem, and those stems.
    pub failed_plugins: Vec<FailedPlugin>,
    /// The audio a stem was rendered without, because the file is missing.
    pub missing_audio: Vec<MissingAudio>,
    /// The names of the plugins a stem is without because they are switched off after a crash.
    pub left_out: BTreeSet<String>,
    /// The plugins that could not be loaded: a stem is without them.
    pub missing_plugins: Vec<MissingPlugin>,
}

impl Stems {
    /// Adds what isn't listed yet: an aux with a sample is in every stem that feeds it.
    fn note_missing_audio(&mut self, missing: Vec<MissingAudio>) {
        for m in missing {
            if !self.missing_audio.iter().any(|known| known.place == m.place) {
                self.missing_audio.push(m);
            }
        }
    }
}

/// Adds the plugins a render went without because they are switched off after a crash, and says it in its `warning`.
pub(crate) fn name_left_out(out: &mut Value, names: &BTreeSet<String>) {
    if names.is_empty() {
        return;
    }
    let all = names.iter().map(String::as_str).collect::<Vec<_>>().join(", ");
    render::add_warning(out, format!("rendered without {all}, switched off after a crash (plugins.load_again loads a plugin again)"));
    out["left_out"] = json!(names);
}

/// [`bounce_stems`] in the main format, or folded down to stereo when `fold_stereo`.
pub fn bounce_stems_with(e: &Engine, dir: &str, r: Range, opts: &EncodeOptions, fold_stereo: bool) -> Result<Stems> {
    let mut stems = StemBounce::new(e, dir, r, opts, fold_stereo)?;
    while let Some(job) = stems.next_stem()? {
        let path = job.path().to_path_buf();
        stems.finish_stem(path, job.run()?);
    }
    Ok(stems.out)
}

/// A stems bounce, one [`Bounce`] per stem, so a host can render them over many frames. The stems all come from the
/// session as it was at [`StemBounce::new`]. Dropped halfway, it leaves the stems already written.
pub struct StemBounce {
    session: Arc<Session>,
    /// The file the session was opened from, which no stem may replace.
    document: Option<PathBuf>,
    dir: PathBuf,
    range: Range,
    opts: EncodeOptions,
    fold_stereo: bool,
    /// Each track that gets a stem, with its name and whether it is muted: that one gets a stem only if it plays sound.
    stems: Vec<(TrackId, String, bool)>,
    /// How many of them were handed out, or left out as silent.
    started: usize,
    /// The timing of the whole session, measured for the first stem.
    alignment: Option<soundcraft_mix::Alignment>,
    written: Vec<PathBuf>,
    /// The plugins that were switched off when it began, by track. `session` is without them: one let go again
    /// between two stems is in none of them.
    switched_off: Vec<(TrackId, String)>,
    out: Stems,
}

impl StemBounce {
    /// One stem per audio, instrument and MIDI track that isn't inactive, into `dir`. A muted one gets a stem only when
    /// the mix still plays its pre-fader sends.
    pub fn new(e: &Engine, dir: &str, r: Range, opts: &EncodeOptions, fold_stereo: bool) -> Result<Self> {
        check_bounce_window(BOUNCE_STEMS_ID, r)?;
        let s = e.session();
        if r.len() > s.sample_rate.samples(MAX_BOUNCE_SECS) {
            return Err(EngineError::BadParams(BOUNCE_STEMS_ID.into(), "bounces are limited to 4 hours".into()));
        }
        make_dir(dir)?;
        let stems: Vec<(TrackId, String, bool)> = s
            .tracks
            .iter()
            .filter(|t| matches!(t.kind, TrackKind::Audio | TrackKind::Instrument | TrackKind::Midi) && !t.inactive)
            .filter(|t| !t.mixer.mute || may_send_while_muted(s, t, r.start))
            .map(|t| (t.id, t.name.clone(), t.mixer.mute))
            .collect();
        Ok(Self {
            session: crate::cmd::clap::without_held(e.session_arc()),
            document: e.path.as_deref().map(PathBuf::from),
            dir: PathBuf::from(dir),
            range: r,
            opts: opts.clone(),
            fold_stereo,
            stems,
            started: 0,
            alignment: None,
            written: Vec::new(),
            switched_off: crate::cmd::clap::held_by_track(s),
            out: Stems::default(),
        })
    }

    /// The next stem to render, or `None` after the last. Give what came of it to [`Self::finish_stem`] before asking
    /// for another.
    pub fn next_stem(&mut self) -> Result<Option<Bounce>> {
        caught(BOUNCE_STEMS_ID, || self.make_stem())
    }

    fn make_stem(&mut self) -> Result<Option<Bounce>> {
        let (solo, name) = loop {
            let Some((id, name, muted)) = self.stems.get(self.started) else { return Ok(None) };
            self.started += 1;
            let solo = stem_session(&self.session, *id, self.range);
            if *muted {
                let alignment = self.alignment.get_or_insert_with(|| soundcraft_mix::Alignment::of(&self.session, self.range)).clone();
                if !plays_sound(&solo, self.range, alignment, name, &self.switched_off, &mut self.out)? {
                    continue;
                }
            }
            break (solo, name.clone());
        };
        let path = self.free_path(&name)?;
        // Keep repeat-stem exports compatible, but publish new stems exclusively. A fresh
        // destination does not require the stronger checks needed to replace existing media.
        let replace = writable_entry_found(&path);
        preflight_destination(&self.session, self.document.as_deref(), BOUNCE_STEMS_ID, &path, replace)?;
        // The plugins of the tracks a stem leaves out are not made for it, but the ones it plays keep their timing: an
        // aux's chorus or an automated knob would otherwise land elsewhere than in the mix, and the stems not add up to
        // it. Measuring that makes every plugin of the session, so it waits until there is a file to write.
        let alignment = self.alignment.get_or_insert_with(|| soundcraft_mix::Alignment::of(&self.session, self.range)).clone();
        let job = Bounce::new(Arc::new(solo), &path, self.range, &self.opts, None, false, self.fold_stereo)?;
        Ok(Some(job.with_alignment(alignment).with_switched_off(self.switched_off.clone()).with_replace(replace)))
    }

    /// Where the stem of the track called `track` goes.
    ///
    /// Two tracks can end up at one file: `Vox?` and `Vox*` give the same file name, and `Kick` and `kick` are one
    /// file on a disk that ignores case. The later one is numbered, as Export Clips as Files does. The stems of an
    /// earlier bounce are replaced.
    ///
    /// A name is taken when it is a file written so far, by this name or another. Asking the disk follows links, so
    /// it comes after the check that refuses one leading out of bounds; the browser has no disk to ask. The files
    /// written so far are asked for once for this track, and only when a candidate is on the disk at all, not again
    /// for every number tried.
    fn free_path(&self, track: &str) -> Result<PathBuf> {
        let ext = self.opts.format.extension();
        let file = |k: u32| self.dir.join(render::stem_name(&self.session.name, track, &render::numbered(k, ext)));
        let mut path = file(1);
        let mut earlier: Option<Vec<Option<_>>> = None;
        let mut k = 2u32;
        loop {
            crate::file_access::check_write(&path).map_err(EngineError::Io)?;
            let taken = self.written.contains(&path)
                || file_id(&path)
                    .is_some_and(|id| earlier.get_or_insert_with(|| self.written.iter().map(|w| file_id(w)).collect()).contains(&Some(id)));
            if !taken {
                return Ok(path);
            }
            path = file(k);
            k = k.saturating_add(1);
        }
    }

    /// The stem at `path` is written.
    pub fn finish_stem(&mut self, path: PathBuf, done: Bounced) {
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        for mut f in done.failed_plugins {
            // An aux is in every stem that feeds it.
            match self.out.failed_plugins.iter_mut().find(|known| known.place == f.place) {
                Some(known) => known.files.push(file.to_string()),
                None => {
                    f.files.push(file.to_string());
                    self.out.failed_plugins.push(f);
                }
            }
        }
        for m in done.missing_plugins {
            if !self.out.missing_plugins.contains(&m) {
                self.out.missing_plugins.push(m);
            }
        }
        self.out.note_missing_audio(done.missing_audio);
        self.out.left_out.extend(done.left_out);
        self.out.files.push(path.to_string_lossy().into_owned());
        self.written.push(path);
    }

    /// How far along all the stems are, from 0 to 1, with `stem` the [`Bounce::progress`] of the one being rendered.
    pub fn progress(&self, stem: f32) -> f32 {
        ((self.started.saturating_sub(1) as f32 + stem) / self.stems.len().max(1) as f32).min(1.0)
    }

    /// What `file.bounce_stems` answers: the files, and the audio and plugins missing from some of them.
    pub fn reply(&self) -> serde_json::Value {
        let mut reply = serde_json::json!({"files": self.out.files});
        report_missing_audio(&mut reply, &self.out.missing_audio);
        report_failed_plugins(&mut reply, &self.out.failed_plugins);
        report_missing_plugins(&mut reply, &self.out.missing_plugins);
        name_left_out(&mut reply, &self.out.left_out);
        reply
    }
}

impl From<StripNames> for soundcraft_model::AutoName {
    fn from(n: StripNames) -> Self {
        Self { name: n.name, number: n.number, zeros: n.zeros, suffix: n.suffix, id: 0 }
    }
}

/// The selected clips and render inputs at confirmation, independent of later session edits.
/// The shared document keeps the audio and same-track overlapping clips the renderer needs.
pub struct ClipExport {
    session: Arc<Session>,
    ids: Vec<ClipId>,
    dir: String,
    opts: EncodeOptions,
}

impl ClipExport {
    pub const COMMAND: &str = "file.export_clips";

    /// Resolve the command's selection, format options, and destination without rendering or touching files.
    pub fn prepare(e: &Engine, params: &Value) -> Result<Self> {
        let dir = crate::cmd::str_param(params, "dir").ok_or_else(|| crate::cmd::bad(Self::COMMAND, "`dir` required"))?;
        let ids = crate::cmd::clip_ids_param(e, Self::COMMAND, params)?;
        if ids.is_empty() {
            return Err(crate::cmd::bad(Self::COMMAND, "no clips selected"));
        }
        let opts = crate::cmd::file::encode_options(Self::COMMAND, params, params.get("format").filter(|v| !v.is_null()))?;
        Ok(Self { session: e.session_arc(), ids, dir: dir.to_owned(), opts })
    }

    pub fn dir(&self) -> &str {
        &self.dir
    }

    /// Check all render limits, missing clips, and format support before creating anything,
    /// then write the files one at a time. Returns `(written, clipped)`.
    pub fn run(&self) -> Result<(usize, usize)> {
        let s = &self.session;
        for (track, clip) in self.ids.iter().filter_map(|id| s.find_clip(*id)) {
            let channels = s.track(track).map_or(1, |t| t.channels());
            refuse_longer(s, Self::COMMAND, &clip.name, "export", clip.length, render_limit(channels))?;
        }
        write_clips(s, &self.ids, &self.dir, &self.opts)
    }
}

/// A registered native export awaiting render and write under the confirming client's file roots.
#[cfg(not(target_arch = "wasm32"))]
pub struct PendingClipExport {
    pub(crate) export: ClipExport,
    pub(crate) roots: Option<Arc<crate::file_access::AutomationRoots>>,
    pub(crate) journal: Option<crate::DeferredJournalEntry>,
}

#[cfg(not(target_arch = "wasm32"))]
impl PendingClipExport {
    pub fn run(self) -> Result<FinishedClipExport> {
        let (written, clipped) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let render = || self.export.run();
            match self.roots.as_ref() {
                Some(roots) => crate::file_access::confine(Some(roots), render),
                None => crate::file_access::unconfined(render),
            }
        }))
        .map_err(|p| EngineError::Internal(ClipExport::COMMAND.into(), crate::panic_message(&*p)))??;
        Ok(FinishedClipExport { written, clipped, dir: self.export.dir, journal: self.journal })
    }
}

/// Only a successful render and write can produce a command journal entry.
#[cfg(not(target_arch = "wasm32"))]
pub struct FinishedClipExport {
    written: usize,
    clipped: usize,
    dir: String,
    journal: Option<crate::DeferredJournalEntry>,
}

#[cfg(not(target_arch = "wasm32"))]
impl FinishedClipExport {
    pub fn finish(self, engine: &mut Engine) -> (usize, usize, String) {
        if let Some(entry) = self.journal {
            engine.journal_finish(ClipExport::COMMAND, entry);
        }
        (self.written, self.clipped, self.dir)
    }
}

/// Write each clip as a file named after it into `dir` (in the browser, delivered by name
/// through [`write_file`]). Returns how many were written, and how many an integer depth cut off at full scale.
pub fn export_clips(e: &Engine, ids: &[ClipId], dir: &str, opts: &EncodeOptions) -> Result<(usize, usize)> {
    write_clips(e.session(), ids, dir, opts)
}

fn write_clips(s: &Session, ids: &[ClipId], dir: &str, opts: &EncodeOptions) -> Result<(usize, usize)> {
    // Before anything is written.
    ids.iter().filter_map(|id| s.find_clip(*id)).try_for_each(|(_, c)| refuse_missing_clip(s, "file.export_clips", c))?;
    // A clip the format can't hold is refused before anything is written.
    for (t, _) in ids.iter().filter_map(|id| s.find_clip(*id)) {
        let channels = s.track(t).map_or(1, |t| t.channels());
        let probe = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![vec![0.0]; channels] };
        craft_audio::encode(&probe, opts).map_err(|err| EngineError::Io(err.to_string()))?;
    }
    make_dir(dir)?;
    // A muted clip is exported with its audio, not as silence.
    let mut heard = s.clone();
    for id in ids {
        if let Some(c) = heard.find_clip_mut(*id) {
            c.muted = false;
        }
    }
    let ext = opts.format.extension();
    let mut names = ClipNames::default();
    let (mut written, mut clipped) = (0, 0);
    for id in ids {
        let Some((t, c)) = s.find_clip(*id) else { continue };
        // Only this clip is rendered, so a clip overlapping it on the track is not mixed in.
        let audio = render_track_checked(&heard, t, c.range(), &c.name, |s, t, r| soundcraft_mix::render_one_clip(s, t, *id, r))?;
        let buf = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: audio };
        let bytes = craft_audio::encode(&buf, opts).map_err(|err| EngineError::Io(err.to_string()))?;
        if opts.bit_depth != BitDepth::Float32 && buf.channels.iter().flatten().any(|x| x.abs() > 1.0) {
            clipped += 1;
        }
        let stem = sanitize_name(&c.name);
        if cfg!(target_arch = "wasm32") {
            let path = clip_file(dir, &stem, ext, &mut names, Path::exists)?;
            write_file(&path.to_string_lossy(), &bytes)?;
            written += 1;
            continue;
        }
        let (mut file, path) = create_clip_file(dir, &stem, ext, &mut names, false)?;
        std::io::Write::write_all(&mut file, &bytes).map_err(|err| EngineError::Io(format!("{}: {err}", path.display())))?;
        written += 1;
    }
    Ok((written, clipped))
}

/// Best-effort removal of files this process has just created, after a failed export.
fn remove_created(files: &[PathBuf]) {
    for file in files {
        let _ = std::fs::remove_file(file);
    }
}

/// Create the next free `<stem>.<ext>` in `dir`.
/// A `private` file is created readable by its owner only (whatever the umask allows of that), for a
/// caller that then gives it the access it should have before writing to it.
fn create_clip_file(dir: &str, stem: &str, ext: &str, names: &mut ClipNames, private: bool) -> Result<(std::fs::File, PathBuf)> {
    // The name is taken by creating the file, so whatever entry already has it (a link
    // to elsewhere included) is left alone rather than written through. An occupied name is
    // taken whatever it is (a link whose target is outside the write root too): it is only
    // looked at, never resolved, so the root check does not stop the search for a free name.
    // The folder itself was checked above.
    loop {
        let path = clip_file(dir, stem, ext, names, |p| std::fs::symlink_metadata(p).is_ok())?;
        crate::file_access::check_write(&path).map_err(EngineError::Io)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if private {
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, PRIVATE_FILE_MODE);
        }
        #[cfg(not(unix))]
        let _ = private;
        match options.open(&path) {
            Ok(f) => return Ok((f, path)),
            // taken since it was looked at: `names` has it now, so the next name is tried
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(EngineError::Io(format!("{}: {err}", path.display()))),
        }
    }
}

/// The files an export has named so far, and for each first choice of a file the suffix to try next, so a run of
/// same-named clips, or of long names that are cut to the same one, doesn't count up from 2 again for every clip.
#[derive(Default)]
struct ClipNames {
    taken: std::collections::HashSet<PathBuf>,
    next: std::collections::HashMap<PathBuf, u32>,
}

/// The first of `<stem>.<ext>`, `<stem>-2.<ext>`, … in `dir` that is neither `on_disk` nor already
/// named by this export, recorded in `names`: the browser has no disk to look at, so same-named
/// clips are kept apart by `names`.
fn clip_file(dir: &str, stem: &str, ext: &str, names: &mut ClipNames, on_disk: impl Fn(&Path) -> bool) -> Result<PathBuf> {
    let file = |k: u32| Path::new(dir).join(with_ending(stem, &render::numbered(k, ext)));
    let first = file(1);
    let mut k = names.next.get(&first).copied().unwrap_or(1);
    let mut path = file(k);
    while on_disk(&path) || names.taken.contains(&path) {
        k = k.saturating_add(1);
        if k > 10_000 {
            return Err(EngineError::Io(format!("{dir}: too many files named {stem}")));
        }
        path = file(k);
    }
    names.next.insert(first, k.saturating_add(1));
    names.taken.insert(path.clone());
    Ok(path)
}

// Resolve the existing prefix before remembering the missing suffix. A retry
// can reach the same project through another link, or without the original link.
fn project_base(file: &Path) -> Result<(PathBuf, PathBuf)> {
    let full = std::path::absolute(file).map_err(|err| EngineError::Io(err.to_string()))?;
    let dir = full.parent().ok_or_else(|| EngineError::Io("Missing session folder".into()))?;
    for parent in dir.ancestors() {
        if crate::file_access::check_write(parent).is_err() {
            break;
        }
        match parent.canonicalize() {
            Ok(base) => {
                let suffix = dir.strip_prefix(parent).map_err(|err| EngineError::Io(err.to_string()))?;
                // Creating a missing folder can make a later ".." resolve
                // into a live checkpoint outside the prefix we checked.
                if suffix.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
                    return Err(EngineError::Io("Choose a destination without parent traversal through a missing folder.".into()));
                }
                return Ok((base, suffix.to_owned()));
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(EngineError::Io(format!("{}: {err}", parent.display()))),
        }
    }
    Ok((dir.to_owned(), PathBuf::new()))
}

// The writer may rotate a checkpoint or close the entire working folder.
// Never put a user project inside one that is still in use.
fn check_active_backup(file: &Path) -> Result<()> {
    let (base, _) = project_base(file)?;
    let active = || EngineError::Io("Choose a project folder outside the active autosave.".into());
    if crate::autosave::inside_active_folder(&base) {
        return Err(active());
    }
    // A different process has its own registry. Consult its lock only
    // inside the write scope. At a checkpoint boundary an inaccessible
    // parent cannot establish that the writer is gone.
    let mut at_checkpoint = false;
    for folder in base.ancestors() {
        let marker = folder.join(crate::autosave::LOCK);
        if crate::file_access::check_write(&marker).is_err() {
            if at_checkpoint {
                return Err(active());
            }
            break;
        }
        at_checkpoint = folder
            .file_name()
            .and_then(OsStr::to_str)
            .and_then(|s| s.strip_prefix("version-"))
            .is_some_and(|id| id.len() == 16 && id.bytes().all(|b| b.is_ascii_digit()))
            && ["digest", "session.scraft"].iter().all(|name| {
                let item = folder.join(name);
                crate::file_access::check_write(&item).is_ok() && item.symlink_metadata().is_ok_and(|m| m.is_file())
            });
        if !marker.symlink_metadata().is_ok_and(|m| m.is_file()) {
            continue;
        }
        let lock = std::fs::OpenOptions::new().write(true).open(&marker);
        if !lock.is_ok_and(|f| f.try_lock().is_ok()) {
            return Err(active());
        }
    }
    Ok(())
}

/// The imports a save could not copy, because their originals can't be read any more.
#[derive(Default)]
struct LeftOut {
    /// Index in the session's sources, and the link saved in place of that source.
    links: Vec<(usize, Source)>,
    /// What to tell the person: one line per file.
    why: Vec<String>,
}

/// The audio files a save made, by their path from the session's folder.
type NewFiles = std::collections::HashMap<String, NewFile>;

/// The last session copy an engine saved: its session file and the audio files it made.
#[derive(Default)]
pub(crate) struct SavedCopy {
    file: PathBuf,
    given: NewFiles,
}

/// The audio written to a file, and the sources it was written for.
struct NewFile {
    /// False when the file couldn't be written whole, whether or not a part of it is still there.
    whole: bool,
    audio: Arc<SourceAudio>,
    sources: Vec<soundcraft_model::SourceId>,
}

/// How [`write_session_at`] publishes the session file.
struct Publish<'a> {
    confirm: Option<ConfirmDirectory>,
    explicit_copy: bool,
    /// Receives the file's fingerprint as soon as the rename succeeds, even if a later sync fails.
    fingerprint: Option<&'a mut Option<blake3::Hash>>,
}

/// Write `session` to `path`; returns the session with updated media paths, the number of audio
/// files written, the final path and the fingerprint of the file. `given` gets each audio file as it is made, also one that could
/// be neither finished nor removed, so a save that fails tells which names it used. It also gets the files
/// that went away and couldn't be written again. When `published` is given, it receives the file's
/// fingerprint as soon as the rename succeeds, even if a later directory sync fails.
fn write_session(
    session: &Session,
    path: &str,
    overwrite: bool,
    given: &mut NewFiles,
    left_out: Option<&mut LeftOut>,
    confirm: Option<ConfirmDirectory>,
    published: Option<&mut Option<blake3::Hash>>,
) -> Result<(Session, usize, PathBuf, blake3::Hash)> {
    write_session_at(session, session_file(path), overwrite, given, left_out, Publish { confirm, explicit_copy: false, fingerprint: published })
}

// Browser downloads cannot reuse a file in a native session folder.
#[cfg(target_arch = "wasm32")]
fn holds_memory_audio(_: &Path, _: &SourceAudio) -> bool {
    false
}

/// A same-folder copy can reuse a saved file, including a 24-bit take, only
/// while it still decodes to what is playing. Compare bounded blocks and
/// fall back to writing from the pool on any discrepancy.
#[cfg(not(target_arch = "wasm32"))]
fn holds_memory_audio(path: &Path, audio: &SourceAudio) -> bool {
    if soundcraft_mix::streamed(audio).is_some()
        || crate::file_access::check_read(path).is_err()
        || !std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
    {
        return false;
    }
    let Ok(file) = open_regular(path) else { return false };
    let ext = path.extension().and_then(OsStr::to_str);
    let Ok(mut decoder) = craft_audio::Decoder::open(Arc::new(file), ext, &Default::default()) else { return false };
    let buf = &audio.buffer;
    if decoder.info().sample_rate != buf.sample_rate || decoder.info().channels != buf.num_channels() {
        return false;
    }
    let mut at = 0usize;
    loop {
        let block = match decoder.next_block() {
            Ok(Some(block)) => block,
            Ok(None) => return at == buf.frames(),
            Err(_) => return false,
        };
        let end = at.saturating_add(block.frames());
        if end <= at
            || end > buf.frames()
            || block.num_channels() != buf.num_channels()
            || !buf.channels.iter().zip(&block.channels).all(|(original, part)| {
                original
                    .get(at..end)
                    .is_some_and(|samples| samples.len() == part.len() && samples.iter().zip(part).all(|(a, b)| a.to_bits() == b.to_bits()))
            })
        {
            return false;
        }
        at = end;
    }
}

/// A copy must never remove a sibling it did not create, even one named
/// like the temporary file of a normal Save.
#[cfg(not(target_arch = "wasm32"))]
fn publish_session_copy(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    for tmp in temp_names(path) {
        if let Some(mut file) = create_new_file(&tmp)? {
            let written = file.write_all(bytes).and_then(|()| craft_atomic::sync_file(&file));
            drop(file);
            return replace_with(&tmp, path, written);
        }
    }
    Err(EngineError::Io(format!("{}: no free temporary name", path.display())))
}

/// Write to the already chosen destination, without probing for another extension.
/// An import whose original can no longer be read fails the save, unless `left_out` is given: then
/// the file saved links to the original, and that is noted there.
fn write_session_at(
    session: &Session,
    p: PathBuf,
    overwrite: bool,
    given: &mut NewFiles,
    mut left_out: Option<&mut LeftOut>,
    publish: Publish<'_>,
) -> Result<(Session, usize, PathBuf, blake3::Hash)> {
    let Publish { confirm, explicit_copy, fingerprint: published } = publish;
    use std::collections::{HashMap, HashSet};
    // Before any audio is written: a session saved outside the write root changes nothing.
    crate::file_access::check_write(&p).map_err(EngineError::Io)?;
    check_active_backup(&p)?;
    check_replaceable(&p)?;
    let dir = p.parent().map(Path::to_path_buf).unwrap_or_default();
    let audio_dir = dir.join("Audio Files");
    // Takes and long renders are stored absolute, whichever way the session's own path is given.
    let full_audio_dir = std::path::absolute(&audio_dir).unwrap_or_else(|_| audio_dir.clone());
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
    // The links whose audio is saved with the session, as they were: one stays when its file can't be read.
    let mut links: HashMap<usize, Source> = HashMap::new();
    for (i, src) in s.sources.iter_mut().enumerate() {
        if linked(src) {
            // Its file stays where it is. A path from the session's old folder still names it.
            if !same_dir
                && Path::new(&src.path).is_relative()
                && let Some(f) = &from
                && let Some(original) = path_from(&src.path, &f.join("session.scraft")).map_err(EngineError::Io)?
            {
                src.path = original.into_os_string().into_string().map_err(|_| EngineError::Io("linked file path is not valid Unicode".into()))?;
            }
            // Opening this session file would refuse a path on another network share, so the audio
            // is saved with it, as an import does with a file it can't link. A recording with an
            // identity is found again through the Media Folders, and an autosave opens its links from
            // the place of the session it belongs to.
            let audio = s.pool.get(src.id).filter(|_| !overwrite && unreachable_link(src, &p));
            let Some(audio) = audio else { continue };
            links.insert(i, src.clone());
            src.frames = frames_to_save(src, audio);
            src.sample_rate = s.sample_rate.hz();
            src.reference.external = false;
            src.reference.location = None;
            src.unsaved = true;
        }
        if !same_dir
            && s.pool.get(src.id).is_none()
            && Path::new(&src.path).is_relative()
            && let Some(f) = &from
        {
            // Not from the folder this program runs in, which only `f` may be relative to. It is empty for a bare file name.
            let f = std::path::absolute(Path::new(".").join(f)).unwrap_or_else(|_| f.clone());
            // A path that isn't Unicode can't be stored as it is: it would name another file once read back.
            src.path = f
                .join(&src.path)
                .into_os_string()
                .into_string()
                .map_err(|_| EngineError::Io("missing audio file path is not valid Unicode".into()))?;
        }
        let reusable = |path: &Path| {
            if src.unsaved {
                return false;
            }
            // A scoped save may have set this path without confirming it.
            // Don't retire the checkpoint on the strength of a file name.
            let audio = s.pool.get(src.id);
            if explicit_copy || confirm.is_some() { audio.is_some_and(|a| holds_memory_audio(path, a)) } else { file_found(path) }
        };
        let exists_rel = same_dir && !Path::new(&src.path).is_absolute() && reusable(&dir.join(&src.path));
        let shared = shared_paths.get(i).copied().unwrap_or(false);
        if exists_rel && !shared {
            continue;
        }
        let at = Path::new(&src.path);
        let in_folder = at.strip_prefix(&audio_dir).or_else(|_| at.strip_prefix(&full_audio_dir)).ok().and_then(Path::to_str).map(str::to_string);
        if let Some(f) = in_folder.filter(|_| reusable(at)) {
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
            // The id stays whole in front of the number a name in use gets.
            stem = format!("{}_{}", fit_name(&stem, &format!("_{}_9999.wav", src.id.0)), src.id.0);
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
    // The names in the new folder that sources (by their place in the list) play from, on disk or missing.
    let mut names: HashMap<String, Vec<usize>> = HashMap::new();
    let to_write: HashSet<usize> = pending.iter().flat_map(|(_, _, sources)| sources.iter().copied()).collect();
    for (i, (src, before)) in s.sources.iter().zip(&session.sources).enumerate().filter(|(_, (src, _))| !linked(src)) {
        // A file that went away while the session is open is written again below. Undo can go back to
        // the path it had, so only its own source gets that name.
        let (src, kept) = if to_write.contains(&i) { (before, same_dir && !before.unsaved) } else { (src, true) };
        if let Some(name) = file_name(&src.path).filter(|_| kept && in_audio_files(&dir, &src.path)) {
            names.entry(name).or_default().push(i);
        }
    }
    let mut written = 0;
    for (stem, audio, sources) in &pending {
        let named = |name: &str| names.get(&fold_case(name)).is_some_and(|by| by.iter().any(|i| !sources.contains(i)));
        let ids: Vec<_> = sources.iter().filter_map(|&i| s.sources.get(i)).map(|src| src.id).collect();
        let mut made = |name: &str, whole: bool| {
            given.insert(format!("Audio Files/{name}"), NewFile { whole, audio: Arc::clone(audio), sources: ids.clone() });
        };
        let mut store = || {
            let mut to = Storing { dir: &audio_dir, stem, named: &named, made: &mut made };
            match store_long(&mut to, session, sources, audio, left_out.as_deref_mut(), confirm.is_some()) {
                Ok(Some(stored)) => return Ok(stored),
                Ok(None) => {}
                Err(err) => {
                    // A link whose file can't be read any more (its drive is gone) stays a link: that must not
                    // keep the rest of the session from being saved. A copy that can't be written still does.
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(st) = soundcraft_mix::streamed(audio)
                        && let Some(kept) = sources.iter().map(|i| Some((*i, links.get(i)?.clone()))).collect::<Option<Vec<_>>>()
                        && st.for_each_block(&mut |_| Ok(())).is_err()
                    {
                        if let Some(left_out) = left_out.as_deref_mut() {
                            if let Some((_, link)) = kept.first() {
                                let msg = format!(
                                    "{}: this file can't be read any more, so the session was saved without a copy of it. Reconnect its drive or put the file back, then save again.",
                                    link.path
                                );
                                if !left_out.why.contains(&msg) {
                                    left_out.why.push(msg);
                                }
                            }
                            left_out.links.extend(kept.iter().cloned());
                        }
                        return Ok(Err(kept));
                    }
                    return Err(err);
                }
            }
            make_dir(&audio_dir)?;
            let audio = soundcraft_mix::whole(audio).map_err(EngineError::Io)?;
            store_wav(&audio_dir, stem, &audio.buffer, &named, &mut made).map(Ok)
        };
        let stored = store().inspect_err(|_| {
            // With the session's whole folder away, its files come back with it. The empty folder of a bare
            // file name is the working folder, which is there.
            if !dir.as_os_str().is_empty() && crate::file_access::check_read(&dir).is_ok() && !dir.is_dir() {
                return;
            }
            // Its own file went away while the session was open, so for now only memory has this audio.
            for path in sources.iter().filter_map(|&i| session::saved_here(session.sources.get(i)?, &dir)) {
                given.insert(path, NewFile { whole: false, audio: Arc::clone(audio), sources: ids.clone() });
            }
        })?;
        let (name, new) = match stored {
            Ok(stored) => stored,
            Err(links) => {
                for (i, link) in links {
                    if let Some(src) = s.sources.get_mut(i) {
                        *src = link;
                    }
                }
                continue;
            }
        };
        // The name is taken for the rest of this save, whatever the folder holds by then (it may have been moved).
        names.entry(fold_case(&name)).or_default().extend(sources.iter().copied());
        #[cfg(test)]
        AFTER_AUDIO.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook();
            }
        });
        // Streamed copies are checked when rebinding. Check short takes too,
        // before publishing a project that could retire the last good copy.
        if confirm.is_some() && soundcraft_mix::streamed(audio).is_none() && !holds_memory_audio(&audio_dir.join(&name), audio) {
            return Err(EngineError::Io(format!("{name}: could not verify the saved audio. The recovery copy was kept.")));
        }
        for &i in sources {
            if let Some(src) = s.sources.get_mut(i) {
                src.path = format!("Audio Files/{name}");
            }
        }
        written += usize::from(new);
    }
    // A scoped save may have updated the in-memory paths without confirming
    // publication. Even with nothing queued, those WAVs still need their entry.
    if let Some(sync) = confirm {
        let local_audio = |src: &Source| {
            let path = Path::new(&src.path);
            !linked(src) && (path.starts_with("Audio Files") || path.starts_with(&audio_dir))
        };
        // A missing-media recovery may only have references to offline
        // files. Skip their directory only if it is definitely absent.
        // Still confirm every new or reused copy, and fail closed on errors.
        let absent = || audio_dir.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        if !pending.is_empty()
            || s.sources.iter().any(|src| local_audio(src) && s.pool.contains(src.id))
            || s.sources.iter().any(local_audio) && !absent()
        {
            sync(&audio_dir)?;
        }
    } else if written > 0 {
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
    #[cfg(not(target_arch = "wasm32"))]
    if explicit_copy {
        publish_session_copy(&p, text.as_bytes())?;
        return Ok((s, written, p, blake3::hash(text.as_bytes())));
    }
    let fingerprint = blake3::hash(text.as_bytes());
    let mut renamed = false;
    let res = replace_file_checked(&tmp, &p, text.as_bytes(), confirm, Some(&mut renamed));
    if renamed && let Some(out) = published {
        *out = Some(fingerprint);
    }
    res?;
    Ok((s, written, p, fingerprint))
}

/// Whether `src` is a link that the session file `file` would not open: its path is on another network
/// share ([`stored_path`]), and it has no identity to look for in the Media Folders.
fn unreachable_link(src: &Source, file: &Path) -> bool {
    linked(src) && src.media_identity.is_none() && stored_path(&src.path, file).is_err()
}

/// Write `bytes` to `tmp`, flush it to disk and rename it over `file`, so `file` holds either the
/// old or the new contents, never a mix.
pub fn replace_file(tmp: &Path, file: &Path, bytes: &[u8]) -> Result<()> {
    replace_file_checked(tmp, file, bytes, None, None)
}

type ConfirmDirectory = fn(&Path) -> Result<()>;

/// Publish a checkpoint marker with the same durability as a recovered project.
pub(crate) fn replace_recovery_file(tmp: &Path, file: &Path, bytes: &[u8]) -> Result<()> {
    replace_file_checked(tmp, file, bytes, Some(confirm_directory), None)
}

fn replace_file_checked(tmp: &Path, file: &Path, bytes: &[u8], confirm: Option<ConfirmDirectory>, renamed: Option<&mut bool>) -> Result<()> {
    crate::file_access::check_write(file).map_err(EngineError::Io)?;
    crate::file_access::check_write(tmp).map_err(EngineError::Io)?;
    publish_written(tmp, file, write_synced(tmp, bytes), confirm, renamed)
}

/// Renames `tmp` over `file` once it is `written`, or removes it when writing or renaming failed.
/// The caller has checked both paths ([`crate::file_access::check_write`]).
fn replace_with(tmp: &Path, file: &Path, written: std::io::Result<()>) -> Result<()> {
    publish_written(tmp, file, written, None, None)
}

fn publish_written(
    tmp: &Path,
    file: &Path,
    written: std::io::Result<()>,
    confirm: Option<ConfirmDirectory>,
    renamed: Option<&mut bool>,
) -> Result<()> {
    let dir = file.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    if let Err(err) = written.and_then(|()| readonly_target(file)).and_then(|()| std::fs::rename(tmp, file)) {
        let _ = std::fs::remove_file(tmp);
        return Err(EngineError::Io(format!("{}: {err}", file.display())));
    }
    if let Some(renamed) = renamed {
        *renamed = true;
    }
    if let Some(sync) = confirm {
        // Windows cannot flush directories through File::open. Flush the
        // published file handle after replacement as well as the staging file.
        #[cfg(windows)]
        std::fs::OpenOptions::new()
            .write(true)
            .open(file)
            .and_then(|f| craft_atomic::sync_file(&f))
            .map_err(|err| EngineError::Io(format!("{}: {err}", file.display())))?;
        sync(dir)?;
    } else {
        sync_dir(dir);
    }
    Ok(())
}

fn confirm_directory(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    std::fs::File::open(dir).and_then(|d| craft_atomic::sync_file(&d)).map_err(|err| EngineError::Io(format!("{}: {err}", dir.display())))?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Persist export directory entries, including the parent entry for a newly created directory.
#[cfg(unix)]
fn sync_export_dir(dir: &Path, created: bool) -> Result<()> {
    let sync = |path: &Path| {
        crate::file_access::check_write(path).map_err(EngineError::Io)?;
        std::fs::File::open(path).and_then(|d| craft_atomic::sync_file(&d)).map_err(|e| EngineError::Io(format!("{}: {e}", path.display())))
    };
    sync(dir)?;
    if created {
        sync(dir.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")))?;
    }
    Ok(())
}

/// Refuses a read-only `file` before anything is written for replacing it: rename ignores the read-only
/// bit on Unix, while Windows refuses and so does `write_file`. The entry itself is looked at, not a
/// link's target, as rename replaces the link.
fn readonly_target(file: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(file) {
        Ok(m) if m.permissions().readonly() => Err(std::io::ErrorKind::PermissionDenied.into()),
        _ => Ok(()),
    }
}

/// [`readonly_target`] for callers that would otherwise do work (backups, audio files, an encode)
/// before the rename refuses.
fn check_replaceable(file: &Path) -> Result<()> {
    readonly_target(file).map_err(|err| EngineError::Io(format!("{}: {err}", file.display())))
}

fn sync_dir(dir: &Path) {
    let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
    let _ = std::fs::File::open(dir).and_then(|d| craft_atomic::sync_file(&d));
}

fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = create_new(path)?;
    f.write_all(bytes)?;
    craft_atomic::sync_file(&f)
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
    // #917: a symlinked `Backups/` still sends `create_dir_all`, the copy and every prune
    // through the link, so the backups land wherever the link points. Refuse it outright.
    if std::fs::symlink_metadata(&backups).is_ok_and(|m| m.file_type().is_symlink()) {
        log::warn!("no backup of {}: {} is a link", file.display(), backups.display());
        return;
    }
    // #917: only names in `1..=BACKUP_RUN_LIMIT` take part. A planted
    // `Song backup 4294967295.scraft` used to make every save bail out (`checked_add` overflows)
    // and turn backups off for good, and a planted `Song backup 4294967285.scraft` made every
    // save prune the real backups, because pruning kept only the ten highest. Names outside the
    // range are now never numbered from and never pruned.
    // Only regular files are backups: a folder or link named like one can't be pruned, so it
    // would hold one of the ten places for good (and at `BACKUP_RUN_LIMIT` make the numbering
    // look wrapped). Its name is still taken, so the next backup steps past it.
    // Only the name a save writes counts: `Song backup 010.scraft` or `+10` parses to 10 too, but
    // is no backup, so it is never numbered from, never takes a name and never pruned. Each backup
    // keeps its own file name, so a prune deletes exactly the file the plan chose.
    // The folder is made before it is read, and a folder that can't be made or read stops the
    // backup here with one message, never the save. A file named `Backups` fails `create_dir_all`
    // with `AlreadyExists`, which must not be read as a taken backup name; an unreadable folder
    // would look empty, so each save would add a backup past the ones it can't see and prune none.
    let entries = match std::fs::create_dir_all(&backups).and_then(|()| std::fs::read_dir(&backups)) {
        Ok(entries) => entries,
        Err(err) => {
            log::warn!("no backup of {}: {err}", file.display());
            return;
        }
    };
    let mut found = Vec::new();
    let mut taken = std::collections::BTreeSet::new();
    for f in entries.flatten() {
        let name = f.file_name();
        let Some(n) = name.to_str().and_then(|name| name.strip_prefix(&prefix)?.strip_suffix(&suffix)?.parse::<u32>().ok()) else {
            continue;
        };
        if name.to_str() != Some(format!("{prefix}{n}{suffix}").as_str()) {
            continue;
        }
        if (1..=BACKUP_RUN_LIMIT).contains(&n) {
            taken.insert(n);
            if f.file_type().is_ok_and(|t| t.is_file()) {
                found.push((n, f.metadata().and_then(|m| m.modified()).ok(), name));
            }
        }
    }
    // A time in the future can't be the real save time: a backup planted with one, or left by a
    // clock that was later set back, would rank as the newest for good and every real save would
    // prune the one before it. Such a time is treated as unknown, so the backup ranks below every
    // backup with a real time and is pruned first. "The future" is past both this machine's clock
    // and the time of the file being replaced: the last save wrote that file after every backup
    // before it, and on a shared folder the same file server's clock stamped them all, so a
    // server clock running ahead of this machine never makes a real backup look planted. (Only
    // read the clocks when a time was read, so platforms without file times never ask for them.)
    if found.iter().any(|(_, modified, _)| modified.is_some()) {
        let replaced = std::fs::metadata(file).and_then(|m| m.modified()).ok();
        // A time so late that the slack can't be added to it sets no bound, rather than panic.
        if let Some(latest) = std::time::SystemTime::now().max(replaced.unwrap_or(std::time::UNIX_EPOCH)).checked_add(BACKUP_CLOCK_SLACK) {
            for (_, modified, _) in &mut found {
                if modified.is_some_and(|t| t > latest) {
                    *modified = None;
                }
            }
        }
    }
    let written = write_backup(&found, &mut taken, |n| {
        let dest = backups.join(format!("{prefix}{n}{suffix}"));
        crate::file_access::check_write(&dest).map_err(std::io::Error::other)?;
        copy_new(file, &dest)
    });
    match written {
        Ok(prune) => {
            for old in prune.into_iter().map(|name| backups.join(name)).filter(|old| !may_be_own(old)) {
                let _ = std::fs::remove_file(old);
            }
        }
        Err(err) => log::warn!("no backup of {}: {err}", file.display()),
    }
}

/// Whether the file at `path`, named like a backup, may be a session the user saved there: it has
/// its own file name in it, where a backup has the name of the session it is a copy of. One that
/// can't be read, or that a newer version saved, may be one too. A damaged one no longer opens.
fn may_be_own(path: &Path) -> bool {
    let Ok(text) = read_session_text(path) else { return true };
    match Session::from_json(&text) {
        Ok(s) => is_named(path, &s.name),
        Err(err) => matches!(err, soundcraft_model::SessionError::Version(_)),
    }
}

/// Whether the file at `path` has the name `name`, without its extension. The disk is asked too: a
/// Mac finds a file with the accents of its name in one character or split.
fn is_named(path: &Path, name: &str) -> bool {
    let (Some(stem), Some(ext)) = (path.file_stem().and_then(OsStr::to_str), path.extension().and_then(OsStr::to_str)) else {
        return false;
    };
    // (the name comes from a session file: one with a path in it must not lead to another folder)
    let file = format!("{name}.{ext}");
    let plain = Path::new(&file).file_name() == Some(OsStr::new(&file));
    stem.eq_ignore_ascii_case(name) || (plain && same_path(&path.with_file_name(&file), path))
}

/// Writes the next backup with `write`, given its number, and returns the backups to prune now that
/// it is written (see [`backup_plan`]).
///
/// A name the scan didn't see can still be taken: on a volume that ignores case, renaming
/// `song.scraft` to `Song.scraft` leaves `song backup 1.scraft`, which isn't this session's backup
/// but holds the name `Song backup 1.scraft`. When `write` finds its name taken (`AlreadyExists`),
/// that name counts as taken and the next free one is tried; each try takes one more number, so
/// this ends when the numbers run out. Any other failure ends it at once.
fn write_backup<T: Clone>(
    found: &[(u32, Option<std::time::SystemTime>, T)],
    taken: &mut std::collections::BTreeSet<u32>,
    mut write: impl FnMut(u32) -> std::io::Result<()>,
) -> std::io::Result<Vec<T>> {
    loop {
        let Some((next, prune)) = backup_plan(found, taken) else {
            return Err(std::io::Error::other("backup numbers are exhausted"));
        };
        match write(next) {
            Ok(()) => return Ok(prune),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                taken.insert(next);
            }
            Err(err) => return Err(err),
        }
    }
}

/// How many backups of a session are kept (#426).
const BACKUPS_KEPT: usize = 10;
/// How far past the clock and the replaced file's time a backup's modification time may be and
/// still count, for clocks that differ by a little.
const BACKUP_CLOCK_SLACK: std::time::Duration = std::time::Duration::from_secs(5 * 60);
/// The highest backup number. Numbering counts up to it and then starts again from 1.
const BACKUP_RUN_LIMIT: u32 = 1_000_000;

/// The number the next backup takes and the backups to prune once it is written (by their `T`,
/// the file name), given the backups already in `Backups/` (number, modification time and file name, all within
/// `1..=BACKUP_RUN_LIMIT`) and every name there in that range a save could write (the canonical
/// `<name> backup <n>.<ext>`), backup or not. `None` only when
/// every number is taken.
///
/// Recency is the modification time: backups copied in from elsewhere can carry any number, so the
/// number alone can't say which is newest. A backup without a time (unreadable, or in the future)
/// ranks below every backup with one. Where times tie or are missing, the numbering
/// decides: it counts up and wraps only from `BACKUP_RUN_LIMIT` back to 1, so while
/// `BACKUP_RUN_LIMIT` is there the run from 1 is newer than the rest; otherwise higher is newer.
/// The run from 1 can have gaps (names the saves stepped over, freed later), so it ends at the
/// widest gap between backup numbers, counting the step from `BACKUP_RUN_LIMIT` round to the
/// lowest: ten backups sit in a range of a million, so that gap is the one between the newest and
/// the oldest.
/// The next backup takes the first free name after the newest one, wrapping to 1, so it lands past
/// any names held by something else. The lowest free number would not do: after the first prune
/// it points back at the start of the run, so a new backup would sort as the oldest on a tie.
fn backup_plan<T: Clone>(found: &[(u32, Option<std::time::SystemTime>, T)], taken: &std::collections::BTreeSet<u32>) -> Option<(u32, Vec<T>)> {
    // The numbering has wrapped once `BACKUP_RUN_LIMIT` is taken, by a backup or by anything else
    // the saves stepped past to get back to 1. Only backups count towards the run, though.
    let wrapped = taken.contains(&BACKUP_RUN_LIMIT);
    // The end of the run from 1, while wrapped: the number before the widest gap, or 0 when that
    // gap is the step round from the highest backup, over `BACKUP_RUN_LIMIT`, to the lowest.
    let numbers: std::collections::BTreeSet<u32> = found.iter().map(|&(n, ..)| n).collect();
    let mut run_end = 0;
    if wrapped && let (Some(&lowest), Some(&highest)) = (numbers.first(), numbers.last()) {
        let mut widest = lowest + (BACKUP_RUN_LIMIT - highest);
        for (&low, &high) in numbers.iter().zip(numbers.iter().skip(1)) {
            if high - low > widest {
                widest = high - low;
                run_end = low;
            }
        }
    }
    let by_number = |n: u32| if n <= run_end { u64::from(n) + u64::from(BACKUP_RUN_LIMIT) } else { u64::from(n) };
    // Most recent first.
    let mut by_age = found.to_vec();
    by_age.sort_by_key(|&(n, modified, _)| std::cmp::Reverse((modified, by_number(n))));
    let newest = by_age.first().map_or(0, |&(n, ..)| n);
    let next = (newest + 1..=BACKUP_RUN_LIMIT).chain(1..=newest).find(|n| !taken.contains(n))?;
    // The new backup makes the tenth.
    Some((next, by_age.split_off((BACKUPS_KEPT - 1).min(by_age.len())).into_iter().map(|(.., name)| name).collect()))
}

/// The file a session saved to `path` goes to: `path`, with `.scraft` added when it has no
/// extension and isn't an existing file.
pub fn session_file(path: &str) -> PathBuf {
    let p = PathBuf::from(path);
    // Only a path the write root allows is probed, so a refused one can't be used to test for files.
    let is_file = crate::file_access::check_write(&p).is_ok() && p.is_file();
    if p.extension().is_none() && !is_file { p.with_extension(soundcraft_model::SESSION_EXTENSION) } else { p }
}

/// The file `command` writes when given `path`: a session and a clip group file get their extension
/// when it has none.
pub fn written_file(command: &str, path: &str) -> PathBuf {
    match command {
        "file.export_clip_groups" => crate::clip_group_file::with_extension(path),
        c if c.starts_with("session.") || c == "file.export_selected_tracks_as_session" => session_file(path),
        _ => PathBuf::from(path),
    }
}

/// True when `command` would write over the existing `file` (see [`written_file`]). Save and Save As
/// may write the open session's own file; Save Copy In refuses it in the writer.
pub fn replaces(e: &Engine, command: &str, file: &Path) -> bool {
    match command {
        "session.save" | "session.save_as" | "session.save_copy" => {
            file.exists() && !e.path.as_deref().is_some_and(|own| same_path(Path::new(own), file))
        }
        "session.save_template" | "file.export_selected_tracks_as_session" => file.exists(),
        // Nothing is written over a folder, and in a path prompt it is on the way to a file inside.
        "file.export_session_text"
        | "file.export_midi"
        | "file.stripe_ltc"
        | "file.export_sibelius"
        | "file.send_to_sibelius"
        | "file.print_score"
        | "file.export_clip_groups"
        | "file.export_aaf"
        | "track.save_preset"
        | "ui.shortcut_set" => file.is_file(),
        _ => false,
    }
}

pub(crate) fn same_path(a: &Path, b: &Path) -> bool {
    let full = |p: &Path| if p.as_os_str().is_empty() { Path::new(".").canonicalize() } else { p.canonicalize() };
    a == b || matches!((full(a), full(b)), (Ok(x), Ok(y)) if x == y)
}

/// Compare Save Copy's destination even when the open session file or its folder was moved or deleted.
pub(crate) fn same_save_destination(open: &Path, destination: &Path) -> bool {
    // The deepest folder that exists, resolved, then the rest of the path, ignoring ASCII case.
    fn resolved(path: &Path) -> Option<PathBuf> {
        let path = std::path::absolute(path).ok()?;
        let (folder, found) = path.ancestors().skip(1).find_map(|folder| Some((folder, folder.canonicalize().ok()?)))?;
        Some(found.join(path.strip_prefix(folder).ok()?.as_os_str().to_ascii_lowercase()))
    }

    same_path(open, destination) || matches!((resolved(open), resolved(destination)), (Some(a), Some(b)) if a == b)
}

/// The names a session's audio called `stem` may be stored under, by number: `<stem>.wav`, `<stem>_01.wav`, …
fn stored_name(stem: &str, k: u32) -> String {
    with_ending(stem, &if k == 0 { ".wav".into() } else { format!("_{k:02}.wav") })
}

/// Store `audio` as a 32-bit float WAV, the first of `<stem>.wav`, `<stem>_01.wav`, … in `dir` that is free
/// or already holds exactly the bytes it is written as, so saving never replaces audio; returns the name and
/// whether it was written. It is written and compared a block at a time. A name that is `named` by other audio isn't free while its file is missing. `made` gets the
/// name of a file made here that is still there, and whether it is whole. Where the automation roots allow writing
/// in `dir` but not reading (only a write root), an existing file is never compared, so each save writes
/// a new numbered WAV.
pub(crate) fn store_wav(
    dir: &Path,
    stem: &str,
    audio: &craft_audio::AudioBuffer,
    named: &dyn Fn(&str) -> bool,
    made: &mut dyn FnMut(&str, bool),
) -> Result<(String, bool)> {
    for k in 0..10_000u32 {
        let name = stored_name(stem, k);
        let path = dir.join(&name);
        if named(&name) && std::fs::symlink_metadata(&path).is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound) {
            continue;
        }
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(f) => {
                let done = write_wav(f, audio);
                #[cfg(test)]
                let done = done.and_then(|()| disk_takes_a_file());
                if let Err(err) = done {
                    if remove_unfinished(&path).is_err() {
                        made(&name, false);
                    }
                    return Err(EngineError::Io(format!("{}: {err}", path.display())));
                }
                made(&name, true);
                return Ok((name, true));
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                // Reused only when it may be read: whether it equals the audio must not be
                // learnt about a file the roots allow writing beside but not reading.
                #[cfg(not(target_arch = "wasm32"))]
                if SameBytes::open(&path).is_some_and(|mut same| encode_wav(&mut same, audio).is_ok() && same.matches()) {
                    return Ok((name, false));
                }
            }
            Err(err) => return Err(EngineError::Io(format!("{}: {err}", path.display()))),
        }
    }
    Err(EngineError::Io(format!("{}: no free file name for {stem}", dir.display())))
}

/// Writes the audio of `st`, a take played from disk at `rate`, to a new 32-bit float WAV in
/// `dir` named as [`store_wav`] names it, a block at a time: no more than a block is held, however
/// long the take. As in [`store_wav`], a regular file of that name already there that may be read
/// and holds exactly the bytes the take would be written as is used instead (a copy of the session
/// saved again into the same folder), under any of the names the take may have and by the spelling
/// it has on disk, which the name returned keeps. Every such file is
/// checked before anything is written: the take is encoded again and compared with the file as it
/// goes, so a match needs no room for another copy. Any other name in use, a link included, is
/// passed over without being opened or asked about. Only then is the new file made, at the first
/// free name, through the write roots' check and never over an existing one; a failure removes the
/// part written. `made` is told as in [`store_wav`]. Returns the file's name and whether it is new.
#[cfg(not(target_arch = "wasm32"))]
fn store_streamed(
    dir: &Path,
    stem: &str,
    st: &soundcraft_mix::StreamedAudio,
    rate: u32,
    named: &dyn Fn(&str) -> bool,
    made: &mut dyn FnMut(&str, bool),
    failed: &std::cell::Cell<Failed>,
) -> Result<(String, bool)> {
    let name = |k: u32| stored_name(stem, k);
    // A copy already there is reused under the spelling it has on disk, which the session then
    // records, so the folder still opens on a volume that tells names apart by case. The listing
    // gives that spelling: every entry that is one of the take's names, its case ignored, is
    // compared, in name order, and so is every other entry the system finds under one of those
    // names (by file identity, not by spelling: a volume that ignores Unicode normalization finds
    // a composed name under its decomposed spelling, which no string comparison here would see).
    // On a volume that ignores case or normalization these are the very files that block the
    // names below, so a file passed over for reuse never blocks its name unseen. Case is folded
    // one character at a time, so a letter folds the same alone in the stem as inside the file
    // name (a whole-string lowercase turns a capital sigma that ends the stem into a final sigma,
    // but not one followed by ".wav").
    let fold = |s: &str| s.chars().flat_map(char::to_lowercase).collect::<String>();
    let lower = fold(stem);
    match list_folder(dir) {
        Some(entries) => {
            let mut found: Vec<(u32, String)> = entries
                .into_iter()
                .filter_map(|file| {
                    let k = take_number(&fold(&file), &lower).or_else(|| found_under(dir, &file, &fold, &name))?;
                    Some((k, file))
                })
                .collect();
            found.sort_unstable();
            if let Some((_, file)) = found.into_iter().find(|(_, file)| holds_streamed(&dir.join(file), st, rate)) {
                return Ok((file, false));
            }
        }
        // A folder that may not be listed (a Unix folder its owner may enter but not read) has
        // each name asked of the system, past any gap. A file found is reused only where the
        // system confirms it is spelt exactly that way; one whose spelling cannot be confirmed is
        // passed over and the take written again under a free name.
        None => {
            for k in 0..10_000u32 {
                let path = dir.join(name(k));
                // Only a regular file is looked at: a link is passed over, never followed.
                if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file()) {
                    continue;
                }
                let spelt = std::fs::canonicalize(&path).is_ok_and(|c| c.file_name() == Some(std::ffi::OsStr::new(&name(k))));
                if spelt && holds_streamed(&path, st, rate) {
                    return Ok((name(k), false));
                }
            }
        }
    }
    for k in 0..10_000u32 {
        let path = dir.join(name(k));
        if std::fs::symlink_metadata(&path).is_ok() || named(&name(k)) {
            continue;
        }
        let Some(f) = create_new_file(&path)? else { continue };
        #[cfg(test)]
        STREAMED_OUTPUTS.with(|n| n.set(n.get() + 1));
        let done = write_streamed(f, st, rate);
        #[cfg(test)]
        let done = done.and_then(|()| disk_takes_a_file().map_err(|err| CopyError { why: err.to_string(), writing: true }));
        if let Err(err) = done {
            failed.set(if err.writing { Failed::Writing } else { Failed::Reading });
            if remove_unfinished(&path).is_err() {
                made(&name(k), false);
            }
            return Err(EngineError::Io(format!("{}: {err}", path.display())));
        }
        made(&name(k), true);
        return Ok((name(k), true));
    }
    Err(EngineError::Io(format!("{}: no free file name for {stem}", dir.display())))
}

/// Removes the part of a file that could not be written whole. An error when it can still be there: its
/// disk may be away and come back with it.
fn remove_unfinished(path: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    disk_still_there()?;
    crate::file_access::check_write(path).map_err(std::io::Error::other)?;
    std::fs::remove_file(path)
}

/// Which of the names [`store_streamed`] gives a take of `stem` `file` is: `k` for `{stem}.wav`
/// (0) or `{stem}_{k:02}.wav`, below 10 000.
#[cfg(not(target_arch = "wasm32"))]
fn take_number(file: &str, stem: &str) -> Option<u32> {
    let rest = file.strip_prefix(stem)?.strip_suffix(".wav")?;
    if rest.is_empty() {
        return Some(0);
    }
    let digits = rest.strip_prefix('_')?;
    let k: u32 = digits.parse().ok()?;
    (k > 0 && k < 10_000 && digits == format!("{k:02}")).then_some(k)
}

/// Which of a take's names `file`, a listed entry of `dir` whose spelling is none of them, is
/// found under by the system: the number its ending gives, `k`, or 0, when `name(k)` is a regular
/// file (not a link) and the very file `file` is. Only names that exist are opened, and a file
/// only where it is as long as that name's.
#[cfg(not(target_arch = "wasm32"))]
fn found_under(dir: &Path, file: &str, fold: &dyn Fn(&str) -> String, name: &dyn Fn(u32) -> String) -> Option<u32> {
    let lower = fold(file);
    let base = lower.strip_suffix(".wav")?;
    let numbered = base.rsplit_once('_').and_then(|(_, digits)| {
        let k: u32 = digits.parse().ok()?;
        (k > 0 && k < 10_000 && digits == format!("{k:02}")).then_some(k)
    });
    let path = dir.join(file);
    let len = std::fs::symlink_metadata(&path).ok().filter(|m| m.file_type().is_file())?.len();
    numbered.into_iter().chain([0]).find(|&k| {
        let generated = dir.join(name(k));
        std::fs::symlink_metadata(&generated).is_ok_and(|m| m.file_type().is_file() && m.len() == len) && one_file(&generated, &path)
    })
}

/// Whether two paths that may be read open one file, as the system identifies it.
#[cfg(any(unix, windows))]
fn one_file(a: &Path, b: &Path) -> bool {
    let handle = |p: &Path| open_read(p).ok().and_then(|f| same_file::Handle::from_file(f).ok());
    matches!((handle(a), handle(b)), (Some(x), Some(y)) if x == y)
}

#[cfg(not(any(unix, windows, target_arch = "wasm32")))]
fn one_file(_: &Path, _: &Path) -> bool {
    false
}

#[cfg(test)]
thread_local! {
    /// New files [`store_streamed`] has made on this thread.
    static STREAMED_OUTPUTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Files compared with a take played from disk on this thread.
    pub(crate) static STREAMED_COMPARES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many more audio files saves on this thread finish before the disk goes away ([`DiskGoes`]).
    static DISK_GOES_AFTER: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// The disk is there, without room for another file ([`DiskGoes::full`]).
    static DISK_FULL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// What a test does on this thread after each audio file a save has given its name ([`AfterAudio`]).
    static AFTER_AUDIO: std::cell::RefCell<Option<Box<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
    /// Whether [`store_streamed`] on this thread treats every folder as one it may not list.
    static UNLISTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Names [`store_streamed`] on this thread leaves out of a folder's listing.
    static UNLISTED_NAMES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// While held, the disk goes away as the save on this thread has written one more file after `files`:
/// that file stays, can't be finished and can't be removed.
#[cfg(test)]
pub(crate) struct DiskGoes;

#[cfg(test)]
impl DiskGoes {
    pub(crate) fn after(files: usize) -> DiskGoes {
        DISK_GOES_AFTER.with(|n| n.set(Some(files)));
        DiskGoes
    }

    /// It stays, with no room left: a file breaks off, and its part can be removed.
    pub(crate) fn full() -> DiskGoes {
        DISK_FULL.with(|full| full.set(true));
        DiskGoes
    }
}

#[cfg(test)]
impl Drop for DiskGoes {
    fn drop(&mut self) {
        DISK_GOES_AFTER.with(|n| n.set(None));
        DISK_FULL.with(|full| full.set(false));
    }
}

#[cfg(test)]
fn disk_takes_a_file() -> std::io::Result<()> {
    if DISK_FULL.with(std::cell::Cell::get) { Err(std::io::ErrorKind::StorageFull.into()) } else { disk_still_there() }
}

#[cfg(test)]
fn disk_still_there() -> std::io::Result<()> {
    DISK_GOES_AFTER.with(|n| match n.get() {
        Some(0) => Err(std::io::Error::other("the disk is gone")),
        left => {
            n.set(left.map(|k| k - 1));
            Ok(())
        }
    })
}

/// While held, `hook` runs after each audio file a save on this thread has written and named.
#[cfg(test)]
pub(crate) struct AfterAudio;

#[cfg(test)]
impl AfterAudio {
    pub(crate) fn set(hook: impl Fn() + 'static) -> AfterAudio {
        AFTER_AUDIO.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
        AfterAudio
    }
}

#[cfg(test)]
impl Drop for AfterAudio {
    fn drop(&mut self) {
        AFTER_AUDIO.with(|h| *h.borrow_mut() = None);
    }
}

/// While held, saves on this thread list folders without `name`, as a volume that ignores Unicode
/// normalization lists a file under its spelling on disk only, though another spelling finds it.
#[cfg(test)]
pub(crate) struct ListedWithout;

#[cfg(test)]
impl ListedWithout {
    pub(crate) fn set(name: &str) -> ListedWithout {
        UNLISTED_NAMES.with(|n| n.borrow_mut().push(name.to_string()));
        ListedWithout
    }
}

#[cfg(test)]
impl Drop for ListedWithout {
    fn drop(&mut self) {
        UNLISTED_NAMES.with(|n| n.borrow_mut().clear());
    }
}

/// While held, saves on this thread look for a take's files as in a folder that may not be listed,
/// whatever the process may do.
#[cfg(test)]
pub(crate) struct Unlisted;

#[cfg(test)]
impl Unlisted {
    pub(crate) fn set() -> Unlisted {
        UNLISTED.with(|u| u.set(true));
        Unlisted
    }
}

#[cfg(test)]
impl Drop for Unlisted {
    fn drop(&mut self) {
        UNLISTED.with(|u| u.set(false));
    }
}

/// The names of the entries of `dir` (those spelt in Unicode), where the read roots and the system allow it to be listed.
#[cfg(not(target_arch = "wasm32"))]
fn list_folder(dir: &Path) -> Option<Vec<String>> {
    #[cfg(test)]
    if UNLISTED.with(std::cell::Cell::get) {
        return None;
    }
    crate::file_access::check_read(dir).ok()?;
    let names = std::fs::read_dir(dir).ok()?.filter_map(|entry| entry.ok()?.file_name().into_string().ok());
    #[cfg(test)]
    let names = names.filter(|n| !UNLISTED_NAMES.with(|u| u.borrow().contains(n)));
    Some(names.collect())
}

#[cfg(test)]
thread_local! {
    /// Times [`links_to_unreadable`] on this thread read an original through to see whether it is lost.
    static LOST_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn lost_reads() -> usize {
    LOST_READS.with(std::cell::Cell::get)
}

/// New files the saves on this thread have made for takes played from disk.
#[cfg(test)]
pub(crate) fn streamed_outputs() -> usize {
    STREAMED_OUTPUTS.with(std::cell::Cell::get)
}

/// Whether the file at `path` is a regular file (not a link) that may be read and holds exactly
/// the bytes [`write_streamed`] would write for `st`. The comparison stops at the first difference.
#[cfg(not(target_arch = "wasm32"))]
fn holds_streamed(path: &Path, st: &soundcraft_mix::StreamedAudio, rate: u32) -> bool {
    if !std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file()) {
        return false;
    }
    #[cfg(test)]
    STREAMED_COMPARES.with(|n| n.set(n.get() + 1));
    let Some(mut same) = SameBytes::open(path) else { return false };
    encode_streamed(&mut same, st, rate).is_ok() && same.matches()
}

/// How much of the start of a file [`SameBytes`] holds back: the encoder writes its header there
/// first with a placeholder length and writes it again at the end.
#[cfg(not(target_arch = "wasm32"))]
const SAME_HEAD: u64 = 1 << 16;

/// Where an encoder writes when its output is only compared with `file`, a block at a time.
/// Bytes past [`SAME_HEAD`] must come in order and are compared as they come; the bytes before it
/// are kept (at most [`SAME_HEAD`] of them) and compared at the end. A write that differs fails,
/// which stops the encoder.
#[cfg(not(target_arch = "wasm32"))]
struct SameBytes {
    file: OpenFile,
    len: u64,
    /// When the file was last changed, as it was opened.
    modified: Option<std::time::SystemTime>,
    head: Vec<u8>,
    pos: u64,
    end: u64,
    /// The next byte past the head to be compared.
    next: u64,
    chunk: Vec<u8>,
    differs: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl SameBytes {
    /// To compare with the regular file at `path`, when it may be read.
    fn open(path: &Path) -> Option<SameBytes> {
        let file = open_read(path).ok()?;
        let meta = file.metadata().ok()?;
        let (len, modified) = (meta.len(), meta.modified().ok());
        Some(SameBytes { file, len, modified, head: Vec::new(), pos: 0, end: 0, next: SAME_HEAD, chunk: Vec::new(), differs: false })
    }

    fn compare_tail(&mut self, bytes: &[u8]) -> bool {
        use std::io::{Read, Seek};
        let n = bytes.len() as u64;
        if self.pos != self.next || self.pos.saturating_add(n) > self.len {
            return false;
        }
        if self.next == SAME_HEAD && self.file.seek(std::io::SeekFrom::Start(SAME_HEAD)).is_err() {
            return false;
        }
        self.chunk.resize(bytes.len(), 0);
        if self.file.read_exact(&mut self.chunk).is_err() || self.chunk != bytes {
            return false;
        }
        self.next += n;
        true
    }

    /// Whether everything written matches the whole file.
    fn matches(mut self) -> bool {
        use std::io::{Read, Seek};
        let head = self.end.min(SAME_HEAD) as usize;
        if self.differs || self.end != self.len || self.head.len() != head || (self.end > SAME_HEAD && self.next != self.end) {
            return false;
        }
        let mut start = vec![0u8; head];
        self.file.seek(std::io::SeekFrom::Start(0)).is_ok()
            && self.file.read_exact(&mut start).is_ok()
            && start == self.head
            // Still that long and unchanged now it has all been read: a file another program grew
            // or wrote to meanwhile (as far as the system marks the change) is not it.
            && self.file.metadata().is_ok_and(|m| m.len() == self.end && m.modified().ok() == self.modified)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl std::io::Write for SameBytes {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.differs {
            return Err(std::io::Error::other("differs"));
        }
        let split = usize::try_from(SAME_HEAD.saturating_sub(self.pos)).unwrap_or(usize::MAX).min(buf.len());
        let (head, tail) = buf.split_at(split);
        if !head.is_empty() {
            let at = self.pos as usize;
            if self.head.len() < at {
                self.head.resize(at, 0);
            }
            let keep = (self.head.len() - at).min(head.len());
            self.head[at..at + keep].copy_from_slice(&head[..keep]);
            self.head.extend_from_slice(&head[keep..]);
            self.pos += head.len() as u64;
        }
        if !tail.is_empty() {
            if !self.compare_tail(tail) {
                self.differs = true;
                return Err(std::io::Error::other("differs"));
            }
            self.pos += tail.len() as u64;
        }
        self.end = self.end.max(self.pos);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl std::io::Seek for SameBytes {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        let pos = match to {
            std::io::SeekFrom::Start(p) => Some(p),
            std::io::SeekFrom::End(d) => self.end.checked_add_signed(d),
            std::io::SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        };
        self.pos = pos.ok_or_else(|| std::io::Error::other("seek out of range"))?;
        Ok(self.pos)
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn write_streamed(f: OpenFile, st: &soundcraft_mix::StreamedAudio, rate: u32) -> std::result::Result<(), CopyError> {
    let w = encode_streamed(std::io::BufWriter::new(f), st, rate)?;
    craft_atomic::sync_file(w.get_ref()).map_err(|e| CopyError { why: e.to_string(), writing: true })
}

/// Copies the autosave made of audio that plays from disk, by that audio.
#[cfg(not(target_arch = "wasm32"))]
static AUTOSAVED: std::sync::Mutex<Vec<Autosaved>> = std::sync::Mutex::new(Vec::new());

#[cfg(not(target_arch = "wasm32"))]
struct Autosaved {
    audio: std::sync::Weak<SourceAudio>,
    path: PathBuf,
    stamp: Stamp,
}

/// A file's length and the time it was last written: another file written later under the same
/// name (the autosave can use a name again) doesn't have the same.
#[cfg(not(target_arch = "wasm32"))]
type Stamp = (u64, std::time::SystemTime);

#[cfg(not(target_arch = "wasm32"))]
fn stamp(path: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.len(), m.modified().ok()?))
}

/// Notes that the autosave copied `audio` to `path`, for a save that can't read its file any more.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn note_autosaved(audio: &Arc<SourceAudio>, path: PathBuf) {
    let mut copies = AUTOSAVED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    copies.retain(|c| c.audio.strong_count() > 0 && c.path != path);
    if let Some(stamp) = stamp(&path) {
        copies.push(Autosaved { audio: Arc::downgrade(audio), path, stamp });
    }
}

/// A file a saved session names, at `rate`, and the audio that has played from it since.
#[cfg(not(target_arch = "wasm32"))]
struct SavedFile {
    audio: std::sync::Weak<SourceAudio>,
    path: PathBuf,
    rate: u32,
    stamp: Stamp,
}

#[cfg(not(target_arch = "wasm32"))]
static SAVED: std::sync::Mutex<Vec<SavedFile>> = std::sync::Mutex::new(Vec::new());

/// Notes that `audio` plays from `path`, the copy a save just made of it at `rate`. Undo brings
/// back a session that still names the original, and the next save would have to read all of the
/// copy to know it again. `before` is the file's stamp before it was opened: one replaced since
/// isn't what plays, and isn't noted.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn note_saved(audio: &Arc<SourceAudio>, path: PathBuf, rate: u32, before: Option<Stamp>) {
    let mut saved = SAVED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    saved.retain(|c| c.audio.strong_count() > 0 && !std::ptr::eq(c.audio.as_ptr(), Arc::as_ptr(audio)));
    if let Some(stamp) = stamp(&path).filter(|now| before == Some(*now)) {
        saved.push(SavedFile { audio: Arc::downgrade(audio), path, rate, stamp });
    }
}

/// The name of the copy in `dir` that `audio` plays from, written at `rate`, unless the file
/// changed since the save that wrote it, or is spelt another way on disk now (its case, say):
/// [`store_streamed`] finds the spelling.
#[cfg(not(target_arch = "wasm32"))]
fn saved_copy(dir: &Path, audio: &Arc<SourceAudio>, rate: u32) -> Option<String> {
    // The lock is let go before the folder is asked about: that can take a while on a network drive.
    let (path, was) = {
        let saved = SAVED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let copy = saved.iter().rev().find(|c| std::ptr::eq(c.audio.as_ptr(), Arc::as_ptr(audio)))?;
        (copy.rate == rate).then(|| (copy.path.clone(), copy.stamp))?
    };
    let name = path.file_name()?.to_str()?;
    let there = path.parent().is_some_and(|p| same_path(p, dir))
        && file_found(&path)
        && std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file())
        && stamp(&path) == Some(was)
        && list_folder(dir)?.iter().any(|file| file == name);
    there.then(|| name.to_owned())
}

/// What became of long audio in a save: the file it is in and whether that is new, or, with its
/// original gone, links to it by the index of the source.
type Long = std::result::Result<(String, bool), Vec<(usize, Source)>>;

/// Where a save stores one sound: the folder, the first name to try, and what [`store_wav`] asks and
/// tells about names.
struct Storing<'a> {
    dir: &'a Path,
    stem: &'a str,
    named: &'a dyn Fn(&str) -> bool,
    made: &'a mut dyn FnMut(&str, bool),
}

#[cfg(not(target_arch = "wasm32"))]
impl Storing<'_> {
    /// [`store_streamed`], in the folder it makes where there is none.
    fn streamed(&mut self, st: &soundcraft_mix::StreamedAudio, rate: u32, failed: &std::cell::Cell<Failed>) -> Result<(String, bool)> {
        make_dir(self.dir)?;
        store_streamed(self.dir, self.stem, st, rate, self.named, self.made, failed)
    }
}

/// Writes `audio`, played from disk by the `sources` of `session`, into the folder of `to`. It can be larger
/// than memory, so it is copied a block at a time. `None` for audio held in memory. With
/// `left_out`, an import that can't be read any more is linked and noted there instead of failing.
#[cfg(not(target_arch = "wasm32"))]
fn store_long(
    to: &mut Storing,
    session: &Session,
    sources: &[usize],
    audio: &Arc<SourceAudio>,
    left_out: Option<&mut LeftOut>,
    confirming: bool,
) -> Result<Option<Long>> {
    let Some(st) = soundcraft_mix::streamed(audio) else { return Ok(None) };
    let rate = session.sample_rate.hz();
    // A previous scoped save can leave this file waiting for confirmation.
    // Compare its contents before releasing recovery, even when a replacement
    // has the same size and timestamp as the original.
    if !confirming && let Some(name) = saved_copy(to.dir, audio, rate) {
        return Ok(Some(Ok((name, false))));
    }
    let failed = std::cell::Cell::new(Failed::Before);
    let err = match to.streamed(&st, rate, &failed) {
        Ok(stored) => return Ok(Some(Ok(stored))),
        Err(err) => err,
    };
    let used: Vec<&Source> = sources.iter().filter_map(|&i| session.sources.get(i)).collect();
    let Some(links) = links_to_unreadable(&used, &st, failed.get()) else { return Err(err) };
    if let Some(stored) = links.first().and_then(|link| store_stand_in(to, link, audio, rate)) {
        return stored.map(|stored| Some(Ok(stored)));
    }
    let Some(left_out) = left_out else { return Err(err) };
    if let Some(link) = links.first() {
        left_out.why.push(format!("{}: this file can't be read any more, so the session was saved without a copy of it. Reconnect its drive or put the file back, then save again.", link.path));
    }
    let links: Vec<_> = sources.iter().copied().zip(links).collect();
    left_out.links.extend(links.iter().cloned());
    Ok(Some(Err(links)))
}

/// The browser holds all audio in memory.
#[cfg(target_arch = "wasm32")]
fn store_long(_: &mut Storing, _: &Session, _: &[usize], _: &Arc<SourceAudio>, _: Option<&mut LeftOut>, _: bool) -> Result<Option<Long>> {
    Ok(None)
}

/// [`store_streamed`] for `src`, an import whose `audio` can't be read from its original any more:
/// from the file now at the original's path, when it is the very same one (a drive that was
/// unplugged and is back), or from the autosave's copy. `None` when neither can be read, and an
/// error when one can but its copy can't be written.
#[cfg(not(target_arch = "wasm32"))]
fn store_stand_in(to: &mut Storing, src: &Source, audio: &Arc<SourceAudio>, rate: u32) -> Option<Result<(String, bool)>> {
    let mut store = |stand_in: Arc<SourceAudio>| {
        let same = soundcraft_mix::source_frames(&stand_in) == soundcraft_mix::source_frames(audio)
            && stand_in.buffer.num_channels() == audio.buffer.num_channels();
        let st = soundcraft_mix::streamed(&stand_in).filter(|_| same)?;
        match to.streamed(&st, rate, &std::cell::Cell::new(Failed::Before)) {
            Err(_) if st.for_each_block(&mut |_| Ok(())).is_err() => None,
            stored => Some(stored),
        }
    };
    #[cfg(any(unix, windows))]
    if let Some(stored) = managed::load(Path::new(&src.path), None, src.reference.digest, managed::Want::streamed(rate, crate::SrcQuality::Better))
        .ok()
        .and_then(|l| store(l.audio))
    {
        return Some(stored);
    }
    let copies: Vec<PathBuf> = {
        let known = AUTOSAVED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let here = |c: &&Autosaved| std::ptr::eq(c.audio.as_ptr(), Arc::as_ptr(audio)) && stamp(&c.path) == Some(c.stamp);
        known.iter().filter(here).map(|c| c.path.clone()).collect()
    };
    copies.iter().rev().find_map(|path| store(soundcraft_mix::open_streamed(path, rate, 0).ok()??))
}

/// How far a copy of streamed audio got before it failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failed {
    /// Before any of the audio was read: the folder or the file could not be made.
    Before,
    /// Reading the audio failed.
    Reading,
    /// The audio was read, and the copy could not be written (a full volume).
    Writing,
}

/// `sources`, imports that all still play their original from `st`, as links to that original, once
/// the file can no longer be read: opening the session then finds the very same audio there or says
/// it is offline. `None` when one is any other source, and when the file reads well. `failed` is how
/// far the copy that asked got: the original is not read through for a copy that failed writing, and
/// when nothing of it was read yet, only its two ends are looked at, so a copy that can't be made
/// again and again doesn't cost a read of many gigabytes each time.
pub(crate) fn links_to_unreadable(sources: &[&Source], st: &soundcraft_mix::StreamedAudio, failed: Failed) -> Option<Vec<Source>> {
    let imported = |src: &&Source| src.unsaved && !linked(src) && src.reference.digest.is_some();
    if !sources.iter().all(imported) {
        return None;
    }
    let may_be_lost = match failed {
        Failed::Writing => false,
        Failed::Reading => true,
        Failed::Before => st.decode_span(0, 1).is_err() || st.decode_span(st.frames().saturating_sub(1), 1).is_err(),
    };
    #[cfg(test)]
    if may_be_lost {
        LOST_READS.with(|n| n.set(n.get() + 1));
    }
    // (the file is read last, and once: it can be many gigabytes)
    if !may_be_lost || st.for_each_block(&mut |_| Ok(())).is_ok() {
        return None;
    }
    let link = |src: &&Source| {
        let mut link = (*src).clone();
        link.unsaved = false;
        link.reference.external = true;
        link
    };
    Some(sources.iter().map(link).collect())
}

/// Why a streamed copy failed, and whether it was writing the copy and not reading the audio:
/// only a failed read can mean that the original is lost.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub(crate) struct CopyError {
    pub(crate) why: String,
    pub(crate) writing: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl std::fmt::Display for CopyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

/// Encodes `st` at `rate` into `out` as a 32-bit float WAV, a block at a time.
#[cfg(not(target_arch = "wasm32"))]
fn encode_streamed<W: std::io::Write + std::io::Seek>(out: W, st: &soundcraft_mix::StreamedAudio, rate: u32) -> std::result::Result<W, CopyError> {
    let writing = |why: String| CopyError { why, writing: true };
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32).with_dither(false);
    let width = u16::try_from(st.channels()).map_err(|_| writing("too many channels".to_string()))?;
    let mut enc = craft_audio::FileEncoder::new(out, &opts, rate, width).map_err(|e| writing(e.to_string()))?;
    let wrote = std::cell::Cell::new(false);
    st.for_each_block(&mut |block| match block.first().map_or(0, Vec::len) {
        0 => Ok(()),
        n => enc.write(block, n).map_err(|e| {
            wrote.set(true);
            e.to_string()
        }),
    })
    .map_err(|why| CopyError { why, writing: wrote.get() })?;
    let mut w = enc.finish().map_err(|e| writing(e.to_string()))?;
    w.flush().map_err(|e| writing(e.to_string()))?;
    Ok(w)
}

/// Encodes `audio` into `out` as a 32-bit float WAV, a block at a time: the bytes [`craft_audio::encode`]
/// gives, without holding them all.
fn encode_wav<W: std::io::Write + std::io::Seek>(out: W, audio: &craft_audio::AudioBuffer) -> std::io::Result<W> {
    const BLOCK: usize = 1 << 16;
    let failed = |e: craft_audio::AudioError| std::io::Error::other(e.to_string());
    let frames = audio.channels.first().map_or(0, Vec::len);
    if audio.channels.iter().any(|c| c.len() != frames) {
        return Err(std::io::Error::other("the channels differ in length"));
    }
    let width = u16::try_from(audio.channels.len()).map_err(|_| std::io::Error::other("too many channels"))?;
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32).with_dither(false);
    let mut enc = craft_audio::FileEncoder::new(out, &opts, audio.sample_rate, width).map_err(failed)?;
    for at in (0..frames).step_by(BLOCK) {
        let end = (at + BLOCK).min(frames);
        let block: Vec<&[f32]> = audio.channels.iter().filter_map(|c| c.get(at..end)).collect();
        enc.write(&block, end - at).map_err(failed)?;
    }
    enc.finish().map_err(failed)
}

/// [`encode_wav`] to `file`, made sure of on the disk.
pub(crate) fn write_wav(file: std::fs::File, audio: &craft_audio::AudioBuffer) -> std::io::Result<()> {
    let out = encode_wav(std::io::BufWriter::new(file), audio)?;
    craft_atomic::sync_file(&out.into_inner().map_err(std::io::IntoInnerError::into_error)?)
}

/// Audio files decoded so far, by path: a session may name one file thousands of times.
/// The one name of the file at `p` (links followed), so the same file named two ways is read once.
pub(crate) fn file_key(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// When a file was last written and how long it is: what tells one version of it from the next.
pub(crate) type MovieStamp = (std::time::SystemTime, u64);

/// The [`MovieStamp`] of the file at `path`. `None` when the file may not be read, can't be opened, is not a
/// regular file or can't be asked. A file written again at the same length within the clock's step has the same
/// stamp. The app asks on its UI thread, so the file is opened as [`open_regular`] opens one: a pipe put in the
/// movie's place is not waited on for a writer.
pub(crate) fn movie_stamp(p: &Path) -> Option<MovieStamp> {
    crate::file_access::check_read(p).ok()?;
    let m = open_regular(p).ok()?.metadata().ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// Hands a finished file (name, bytes) to the person on a host without a filesystem: the web app
/// installs one that starts a download. Native builds write files and never install it.
pub type DeliverHook = fn(&str, &[u8]) -> std::result::Result<(), String>;

static DELIVER: std::sync::OnceLock<DeliverHook> = std::sync::OnceLock::new();

/// Install the delivery hook (once, at start-up of the web app).
pub fn set_deliver(h: DeliverHook) {
    let _ = DELIVER.set(h);
}

/// The file [`write_file`] writes for `path`, once the write roots allow it: an existing symlink
/// is followed, and a dangling link is refused even without automation roots.
pub(crate) fn written_path(path: &str) -> Result<PathBuf> {
    let named = Path::new(path);
    let (path, followed) = match std::fs::symlink_metadata(named) {
        Ok(m) if m.file_type().is_symlink() => (std::fs::canonicalize(named).map_err(|err| EngineError::Io(format!("{path}: {err}")))?, true),
        Ok(_) => (named.to_path_buf(), false),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (named.to_path_buf(), false),
        Err(err) => return Err(EngineError::Io(format!("{path}: {err}"))),
    };
    // A followed link's real path: on a mapped drive that names the share, which the local scope
    // allows from here.
    if followed {
        crate::file_access::check_write_canonical(&path).map_err(EngineError::Io)?;
    } else {
        crate::file_access::check_write(&path).map_err(EngineError::Io)?;
    }
    Ok(path)
}

/// The permission bits [`write_new_file`] creates a file with: readable by its owner only.
#[cfg(unix)]
const PRIVATE_FILE_MODE: u32 = 0o600;

/// Writes `bytes` to `path` only while nothing is there, so a file that appeared after the
/// caller checked is never replaced. The browser has no files to protect: it delivers a download.
/// `prepare` runs on the new file before anything is written to it.
pub(crate) fn write_new_file(path: &str, bytes: &[u8], prepare: impl FnOnce(&std::fs::File) -> std::io::Result<()>) -> Result<()> {
    if cfg!(target_arch = "wasm32") {
        return write_file(path, bytes);
    }
    crate::file_access::check_write(path).map_err(EngineError::Io)?;
    let err = |err: std::io::Error| EngineError::Io(format!("{path}: {err}"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, PRIVATE_FILE_MODE);
    let mut file = options.open(path).map_err(err)?;
    if let Err(error) = prepare(&file).and_then(|()| std::io::Write::write_all(&mut file, bytes)).and_then(|()| craft_atomic::sync_file(&file)) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(err(error));
    }
    Ok(())
}

/// Delete the file at `path`, which must be inside the automation write root when there is one.
/// Errors name the file.
pub(crate) fn remove_file(path: &Path) -> Result<()> {
    crate::file_access::check_write(path).map_err(EngineError::Io)?;
    std::fs::remove_file(path).map_err(|err| EngineError::Io(format!("{}: {err}", path.display())))
}

/// Removes the regular files in `dir` (not below it) whose names `is_named` accepts, each as [`remove_file`] does (inside
/// the automation write root when there is one). What can't be listed or removed is left where it is.
pub(crate) fn remove_files_named(dir: &Path, is_named: impl Fn(&str) -> bool) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if entry.file_name().to_str().is_some_and(&is_named) && entry.file_type().is_ok_and(|t| t.is_file()) {
            let _ = remove_file(&entry.path());
        }
    }
}

/// `path` resolved (`..`, links and, where the file system ignores case, its spelling on disk), or
/// as spelled when it can't be, so that two spellings of one file compare equal.
pub(crate) fn resolved(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Write one output file: to `path` natively; in the browser, delivered under its file name.
/// Without this, every export on the web failed with «operation not supported on this platform».
/// A file already there is replaced as [`write_file_replacing`] replaces one, so an export that
/// fails (a full disk, a drive that went away) leaves the old file whole (#2144). A file that
/// can't be replaced that way is refused.
///
/// On Linux, macOS and Windows the new file is written beside the old one and takes its place, so
/// the old file is never written where it is; the disk needs room for the new one beside it. If the
/// app stops mid-export the old file is whole, and what was written so far stays beside it under a
/// `.part` name, which later exports step over. On the BSDs the file is written where it is
/// ([`write_in_place`]) with its old contents kept beside it meanwhile: a write that fails puts
/// them back at once, but if that fails too (the error then names the copy) or the app stops
/// mid-export, the file stays cut short, with the copy beside it, until the next export to that
/// name puts the old contents back first. Nothing reopens an export the way a preset is reopened.
/// The copy holds the old and the new contents, so the disk needs room for both beside the file.
///
/// On macOS a file that may be written but not replaced is refused: one whose access list or folder
/// forbids deleting it, or one that can't be read, since what it carries is read from it.
///
/// On Windows the swap needs the old file free to be renamed: a program that holds it open
/// without sharing deletion blocks the export (the old file stays), where writing in place only
/// needed write sharing. The old file is moved aside for the swap and then removed; if a program
/// holds that copy open, the export has still succeeded and the copy stays beside it under a
/// `.part` name. The swap also needs leave to change the old file's access list. Where that is
/// missing, as in a shared folder that only lets people change files, the file is written where it
/// is ([`write_over`]), with its old contents kept beside it meanwhile.
///
/// Bounces and session templates do not come here: they have their own replacement
/// ([`replace_with`]), which also leaves the old file whole when a write fails.
pub fn write_file(path: &str, bytes: &[u8]) -> Result<()> {
    if cfg!(target_arch = "wasm32") {
        let deliver = DELIVER.get().ok_or_else(|| EngineError::Io("saving files is not available in this build".into()))?;
        let name = Path::new(path).file_name().and_then(OsStr::to_str).filter(|n| !n.is_empty()).unwrap_or("Untitled");
        return deliver(name, bytes).map_err(EngineError::Io);
    }
    let (path, metadata) = export_target(path)?;
    replace_resolved(&path, metadata.as_ref(), bytes, false, std::io::Write::write_all)
}

/// Like [`write_file`], but for a file that must not exist yet: an existing file at `path` is
/// refused, as is another one that takes the name while the bytes are staged. The name is claimed
/// by an exclusive publication, so no other file is replaced. The new file has the same privacy as
/// one [`write_file`] creates.
///
/// Where the volume has no exclusive publication (some FAT-family volumes on Unix), the staged
/// bytes are copied into a destination opened exclusively instead. That fallback exposes the final
/// name while it copies; if the copy fails the command reports the error and leaves the partial file
/// there. Another writer may have taken that name in the meantime, so retry with a fresh path rather
/// than removing or replacing the file unless you have verified it is still the incomplete export.
pub(crate) fn write_file_new(path: &str, bytes: &[u8]) -> Result<()> {
    if cfg!(target_arch = "wasm32") {
        return write_file(path, bytes);
    }
    #[cfg(any(unix, windows))]
    {
        let (path, metadata) = export_target(path)?;
        if metadata.is_some() {
            return Err(EngineError::Io(format!("{}: {}", path.display(), std::io::Error::from(std::io::ErrorKind::AlreadyExists))));
        }
        write_new_resolved(&path, bytes, std::io::Write::write_all)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, bytes);
        Err(EngineError::Io("saving new files is not available in this build".into()))
    }
}

/// [`write_file_new`] once the target is resolved and does not exist. `write` puts the bytes in
/// the new file beside `path`, before it is published there without replacing anything.
#[cfg(any(unix, windows))]
fn write_new_resolved(file: &Path, bytes: &[u8], write: impl Fn(&mut std::fs::File, &[u8]) -> std::io::Result<()>) -> Result<()> {
    let failed = |err: &dyn std::fmt::Display| EngineError::Io(format!("{}: {err}", file.display()));
    let (tmp, f) = new_beside_read_write(file)?;
    let tmp = match tempfile::TempPath::try_from_path(&tmp) {
        Ok(tmp) => tmp,
        Err(err) => {
            drop(f);
            let _ = std::fs::remove_file(&tmp);
            return Err(failed(&err));
        }
    };
    let mut staged = tempfile::NamedTempFile::from_parts(f, tmp);
    write(staged.as_file_mut(), bytes).and_then(|()| craft_atomic::sync_file(staged.as_file())).map_err(|err| failed(&err))?;
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    publish_new_file(staged, file, len, true, "export").map_err(|err| failed(&err))?;
    sync_dir(file.parent().unwrap_or(Path::new("")));
    Ok(())
}

/// Whether [`write_file`] could write to `path` now, for an export that writes other files first: refused here, it
/// leaves none of them behind. Leaves `path` as it is, and nothing beside it.
pub(crate) fn check_export_target(path: &str) -> Result<()> {
    if cfg!(target_arch = "wasm32") {
        return Ok(());
    }
    let (path, replaced) = export_target(path)?;
    if replaced.is_some() {
        // Where a file is replaced in place, what that refuses is checked: it needs the file open for
        // reading and writing, and a copy an interrupted save left beside it to be one that save kept.
        #[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
        check_in_place_target(&path)?;
        #[cfg(not(all(unix, not(any(target_os = "linux", target_os = "macos")))))]
        let held = Held::open(&path).map_err(|err| EngineError::Io(format!("{}: {err}", path.display())))?;
        // Linux and macOS put a new file in its place, which must be able to take what the old one has. That is tried
        // on one, made as the writer makes its own and removed again: whether an owner, group or access list
        // can be given depends on the folder and the volume as much as on the account.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let (tmp, new) = new_beside(&path)?;
            let kept = keep_permissions(&new, &path, Some(&held));
            drop(new);
            let _ = std::fs::remove_file(&tmp);
            kept.map_err(|err| EngineError::Io(format!("{}: {err}", path.display())))?;
        }
        #[cfg(not(unix))]
        let _ = held;
    }
    Ok(())
}

/// Why [`keep_permissions`] refuses to replace a file whose group it can't keep.
#[cfg(unix)]
const GROUP_NOT_KEPT: &str = "the file's group can't be kept, and the old group had more access to it than everyone else";

/// Whether the group bits of `mode` let the group do something the others bits don't. Such a group
/// can't be dropped or swapped for another without locking someone out or letting someone in; one
/// with no more than everyone has can: the same mode under another group grants it nothing extra.
#[cfg(unix)]
fn group_has_more_than_others(mode: u32) -> bool {
    (mode >> 3) & 0o7 & !(mode & 0o7) != 0
}

/// The file [`write_file`] writes for `path`, with its links followed, and what is there now.
fn export_target(path: &str) -> Result<(PathBuf, Option<std::fs::Metadata>)> {
    crate::file_access::check_write(path).map_err(EngineError::Io)?;
    let path = written_path(path)?;
    let metadata = match std::fs::metadata(&path) {
        Ok(m) if m.is_file() => Some(m),
        Ok(_) => return Err(EngineError::Io(format!("{}: not a regular file", path.display()))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(EngineError::Io(format!("{}: {err}", path.display()))),
    };
    if metadata.as_ref().is_some_and(|m| m.permissions().readonly()) {
        return Err(EngineError::Io(format!("{}: {}", path.display(), std::io::Error::from(std::io::ErrorKind::PermissionDenied))));
    }
    Ok((path, metadata))
}

/// [`write_file`] for a small document that must never be left half written: the bytes go to a
/// synced file beside `path`, which then replaces it, so a failed write keeps the old file whole.
/// A link at `path` is followed, as [`write_file`] follows it; a folder or a read-only file there
/// is refused. A file it replaces keeps its permissions: on Unix its owner, group and mode (a new file is
/// created private), on Linux its access control list and security label, and on macOS its access
/// list, extended attributes, flags and creation date; on Windows its access list and attributes,
/// which there may mean writing it where it is ([`write_over`]). If they can't be kept, the old file
/// stays. The BSDs keep access lists where no safe interface reaches them, so there a file is
/// replaced in place by [`write_in_place`], which keeps it the same file.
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
    replace_resolved(&file, replaced.as_ref(), bytes, true, std::io::Write::write_all)
}

/// [`write_file_replacing`] and [`write_file`] once the file is known: `file` has its links
/// followed and passed the callers' checks, and `replaced` is what was found there. A file being
/// replaced must be one this user may write and have no second name (#1359: a hard link inside an
/// automation root can name a file outside it), and it is only replaced while it is still the
/// file found, with the mode, owner, group and access list it had: otherwise the new file would
/// undo a change made to them meanwhile. A name that was free must still be free. That last check
/// and the swap are two calls, so a file put there between them is replaced unseen. `write` puts
/// the bytes in the new file.
///
/// `read_checked`: where a file is written in place, its old contents are read to keep a copy of
/// them while it is written. A preset is a file the caller also reads, so reading it must be
/// allowed. An export only writes: a caller allowed to write the file and nothing more replaces
/// it as before, and the old contents go nowhere but that private copy, removed afterwards.
fn replace_resolved(
    file: &Path,
    replaced: Option<&std::fs::Metadata>,
    bytes: &[u8],
    read_checked: bool,
    write: impl Fn(&mut std::fs::File, &[u8]) -> std::io::Result<()>,
) -> Result<()> {
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
    if replaced.is_some() {
        return if read_checked { write_in_place(file, bytes, write) } else { write_in_place_unread(file, bytes, write) };
    }
    #[cfg(not(all(unix, not(any(target_os = "linux", target_os = "macos")))))]
    let _ = read_checked;
    let held = match replaced {
        Some(_) => Some(Held::open(file).map_err(|err| EngineError::Io(format!("{}: {err}", file.display())))?),
        None => None,
    };
    // The new file is given what the old one had when it was opened here, which is also what the old
    // one is compared with before the swap: a mode changed since the caller looked is not put back.
    #[cfg(unix)]
    let replaced = held.as_ref().map(|held| &held.0).or(replaced);
    // A copy an interrupted in-place save left beside a preset that is gone guards nothing now; it
    // goes before a new file could take the old one's place.
    if replaced.is_none() {
        discard_saving_copy(file)?;
    }
    let (tmp, mut f) = new_beside(file)?;
    // If the old file's permissions can't be given to the new one, the old file is kept.
    let kept = keep_permissions(&f, file, held.as_ref());
    let written = kept.and_then(|()| write(&mut f, bytes)).and_then(|()| craft_atomic::sync_file(&f));
    drop(f);
    let written = written.and_then(|()| held.as_ref().map_or_else(|| still_free(file), |held| held.unchanged(file)));
    swap_in(&tmp, file, written, held.as_ref(), |file| write(file, bytes))?;
    // The file a copy beside it guarded has just been replaced by another. The new file is in place, so a
    // copy that can't be removed doesn't make this save a failure; a later save or load settles it.
    let _ = discard_saving_copy(file);
    Ok(())
}

/// Makes the file that is written beside `file` to take its place, under the first of [`temp_names`]
/// nothing holds yet: an entry already there, even a link, is never opened or removed.
fn new_beside(file: &Path) -> Result<(PathBuf, std::fs::File)> {
    new_beside_with(file, false)
}

/// [`new_beside`] for a new export that the Unix no-replace fallback may copy from this same handle.
#[cfg(any(unix, windows))]
fn new_beside_read_write(file: &Path) -> Result<(PathBuf, std::fs::File)> {
    new_beside_with(file, true)
}

fn new_beside_with(file: &Path, readable: bool) -> Result<(PathBuf, std::fs::File)> {
    for tmp in temp_names(file) {
        crate::file_access::check_write(&tmp).map_err(EngineError::Io)?;
        let mut options = std::fs::OpenOptions::new();
        if readable {
            options.read(true);
        }
        options.write(true).create_new(true);
        // The file being replaced may be private: the new one starts private and only takes the
        // old file's permissions before anything is written to it.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        // On Windows it has the folder's access list until the swap: nobody else opens it while it
        // is written.
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0);
        match options.open(&tmp) {
            Ok(f) => return Ok((tmp, f)),
            Err(err) if matches!(err.kind(), std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::PermissionDenied) && tmp.exists() => {}
            Err(err) => return Err(EngineError::Io(format!("{}: {err}", tmp.display()))),
        }
    }
    Err(EngineError::Io(format!("{}: no free name to write the new file through", file.display())))
}

fn changed_meanwhile() -> std::io::Error {
    std::io::Error::other("the file changed while the new one was being written; nothing was replaced")
}

/// Nothing has taken the name of a `file` that was not there when its save began. One that has is
/// not the file the caller found, and none of the checks on a file being replaced were made on it.
fn still_free(file: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(file) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
        Ok(_) => Err(std::io::Error::other("another file took this name while the new one was being written; it was left as it is")),
    }
}

/// The file [`replace_resolved`] is about to replace, as it was found, with its [`access_rules`].
#[cfg(unix)]
struct Held(std::fs::Metadata, Vec<Option<Vec<u8>>>);

#[cfg(unix)]
impl Held {
    /// Opens `file` for writing without changing it: a folder that takes new files is not leave
    /// to replace a file in it that this user may not write.
    fn open(file: &Path) -> std::io::Result<Held> {
        use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
        let named = std::fs::symlink_metadata(file)?;
        #[cfg(target_os = "macos")]
        refuse_locked(&named)?;
        // Without waiting: a FIFO put under the name since it was looked at would wait here for a reader.
        let opened = std::fs::OpenOptions::new().write(true).custom_flags(O_NONBLOCK).open(file)?.metadata()?;
        if !opened.is_file() || (opened.dev(), opened.ino()) != (named.dev(), named.ino()) {
            return Err(std::io::Error::other("not a regular file"));
        }
        if opened.nlink() > 1 {
            return Err(hard_link_export_error());
        }
        #[cfg(target_os = "macos")]
        refuse_undeletable(file)?;
        Ok(Held(opened, access_rules(file)?))
    }

    fn unchanged(&self, file: &Path) -> std::io::Result<()> {
        use std::os::unix::fs::MetadataExt as _;
        let (was, now) = (&self.0, std::fs::symlink_metadata(file)?);
        let same = (now.dev(), now.ino(), now.nlink()) == (was.dev(), was.ino(), 1)
            && (now.mode(), now.uid(), now.gid()) == (was.mode(), was.uid(), was.gid())
            // One person's access can be taken off the list with the mode staying as it was.
            && access_rules(file)? == self.1;
        if same { Ok(()) } else { Err(changed_meanwhile()) }
    }
}

/// Refuses a file that is locked in the Finder: the system's own answer to opening one for writing is
/// "Operation not permitted", which doesn't say why.
#[cfg(target_os = "macos")]
fn refuse_locked(found: &std::fs::Metadata) -> std::io::Result<()> {
    // `UF_IMMUTABLE` and `SF_IMMUTABLE` of `<sys/stat.h>`: locked by its owner, or by the system.
    const LOCKED: u32 = 0x0002 | 0x0002_0000;
    if std::os::macos::fs::MetadataExt::st_flags(found) & LOCKED != 0 {
        return Err(std::io::Error::other("the file is locked; unlock it to replace it"));
    }
    Ok(())
}

/// Refuses a file this user may write but not delete, by its access list or its folder's: the swap
/// needs that leave. Asked before anything is made beside it, since the new file takes on the same
/// list and could then not be removed again either.
#[cfg(target_os = "macos")]
fn refuse_undeletable(file: &Path) -> std::io::Result<()> {
    use rustix::io::Errno;
    // `_DELETE_OK` of `<sys/unistd.h>`: the question the system asks itself when a file is renamed over this one.
    match rustix::fs::access(file, rustix::fs::Access::from_bits_retain(1 << 12)) {
        Err(Errno::ACCESS | Errno::PERM) => Err(std::io::Error::other(
            "you may change this file but not replace it, because its access list or its folder forbids deleting it; choose a new path",
        )),
        asked => Ok(asked?),
    }
}

/// The file [`replace_resolved`] is about to replace: which one it was (volume and index).
#[cfg(windows)]
struct Held((u32, u64));

#[cfg(windows)]
impl Held {
    /// Which file is at `file`, a regular one with no second link, opened with `access`.
    fn identity(file: &Path, access: winsafe::co::GENERIC) -> std::io::Result<(u32, u64)> {
        use winsafe::{HFILE, co};
        // A verbatim path, so one longer than `MAX_PATH` opens too.
        let absolute = std::fs::canonicalize(file)?;
        let name = absolute.to_str().filter(|p| !p.contains('\0')).ok_or(std::io::ErrorKind::InvalidInput)?;
        let io_error = |err: co::ERROR| std::io::Error::other(err.to_string());
        let share = co::FILE_SHARE::READ | co::FILE_SHARE::WRITE | co::FILE_SHARE::DELETE;
        let (handle, _) =
            HFILE::CreateFile(name, access, Some(share), None, co::DISPOSITION::OPEN_EXISTING, co::FILE_ATTRIBUTE::NORMAL, None, None, None)
                .map_err(io_error)?;
        if handle.GetFileType().map_err(io_error)? != co::FILE_TYPE::DISK {
            return Err(std::io::Error::other("not a regular file"));
        }
        let info = handle.GetFileInformationByHandle().map_err(io_error)?;
        match info.nNumberOfLinks {
            1 => Ok((info.dwVolumeSerialNumber, info.nFileIndex())),
            0 => Err(std::io::ErrorKind::Unsupported.into()),
            _ => Err(hard_link_export_error()),
        }
    }

    /// Opens `file` for writing without changing it: the folder's leave to make and rename files
    /// is not leave to replace a file this user is denied writing.
    fn open(file: &Path) -> std::io::Result<Held> {
        Held::identity(file, winsafe::co::GENERIC::WRITE).map(Held)
    }

    fn unchanged(&self, file: &Path) -> std::io::Result<()> {
        // Asks for no access to the bytes: only which file is there now.
        match Held::identity(file, winsafe::co::GENERIC::default()) {
            Ok(now) if now == self.0 => Ok(()),
            _ => Err(changed_meanwhile()),
        }
    }
}

#[cfg(not(any(unix, windows)))]
struct Held;

#[cfg(not(any(unix, windows)))]
impl Held {
    fn open(_file: &Path) -> std::io::Result<Held> {
        Ok(Held)
    }

    fn unchanged(&self, _file: &Path) -> std::io::Result<()> {
        Ok(())
    }
}

/// Puts the `written` file `tmp` in place of `file`. On Windows a file being replaced is swapped
/// with `ReplaceFile`, which gives the new file the old one's access list and attributes; a plain
/// rename would give it the folder's. `ReplaceFile` opens the old file with `WRITE_DAC` for that,
/// so it is refused where this user may write the file but not change who may. Its flag to go on
/// without (`REPLACEFILE_IGNORE_ACL_ERRORS`) would lose the old list, so there `write` puts the new
/// bytes in the old file itself ([`write_over`]). `held` is the file being replaced, if there is one.
#[cfg(windows)]
fn swap_in(
    tmp: &Path,
    file: &Path,
    written: std::io::Result<()>,
    held: Option<&Held>,
    write: impl Fn(&mut std::fs::File) -> std::io::Result<()>,
) -> Result<()> {
    let Some(held) = held else {
        return replace_with(tmp, file, written);
    };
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
        // "Access is denied" comes before anything is moved, so the old file has its name. Any other
        // failure (a program that holds the file open, say) is no reason to write into it.
        let untouched = std::fs::symlink_metadata(file).is_ok() && std::fs::symlink_metadata(&backup).is_err();
        let new_file_left = settle_failed_swap(file, tmp, &backup);
        if err.kind() == std::io::ErrorKind::PermissionDenied && untouched {
            // Where files can't be removed, writing on would leave the new file and the copy of the
            // old contents beside the target with every export: refuse before the file is touched.
            if let Err(left) = new_file_left {
                return Err(failed(&format!("the new file {} could not be removed ({left}), so the old file was left as it is", tmp.display())));
            }
            return write_over(file, held, &backup, write);
        }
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
    // The code is kept, so that "access is denied" can be told from the rest.
    winsafe::ReplaceFile(&old, &new, Some(&aside), winsafe::co::REPLACEFILE::default())
        .map_err(|err| i32::try_from(err.raw()).map_or_else(|_| std::io::Error::other(err.to_string()), std::io::Error::from_raw_os_error))
}

/// Writes into the old `file` where Windows doesn't let this user swap it for a new one, so it
/// stays the same file with the access list it has. A whole, synced copy of its old contents is
/// first made under the free name `backup` beside it, and removed once the new contents are synced.
/// If no copy can be made, the file isn't touched. If the write fails, the old contents are put
/// back; if even that fails, the copy stays and the error names it. The copy that can't be removed
/// after a write or a put-back (a folder that lets this user make files but not delete them) stays
/// too, and the error names it, though the new contents are written. It stays too if this process
/// stops mid-write, and nothing puts it back by itself. The file isn't cut short before it is
/// written, so on a full disk the old contents still have their room. Only the file that was
/// `held` is written, and nobody else can write, move or remove it, or open the copy, meanwhile.
#[cfg(windows)]
fn write_over(file: &Path, held: &Held, backup: &Path, write: impl Fn(&mut std::fs::File) -> std::io::Result<()>) -> Result<()> {
    use std::io::{Read as _, Seek as _, Write as _};
    use std::os::windows::fs::OpenOptionsExt as _;
    const FILE_SHARE_READ: u32 = 1;
    let failed = |err: &dyn std::fmt::Display| EngineError::Io(format!("{}: {err}", file.display()));
    crate::file_access::check_write(backup).map_err(EngineError::Io)?;
    let mut target = std::fs::OpenOptions::new().read(true).write(true).share_mode(FILE_SHARE_READ).open(file).map_err(|err| failed(&err))?;
    // Checked with the file open: from here on no other can take its name.
    held.unchanged(file).map_err(|err| failed(&err))?;
    let mut old = Vec::new();
    target.read_to_end(&mut old).map_err(|err| failed(&err))?;
    let mut copy = std::fs::OpenOptions::new().write(true).create_new(true).share_mode(0).open(backup).map_err(|err| failed(&err))?;
    // Removes the copy; if that fails it stays beside the file, and the error says where.
    let drop_copy = |copy: std::fs::File| {
        drop(copy);
        std::fs::remove_file(backup)
            .map_err(|err| format!("the copy of the old contents could not be removed ({err}) and stays in {}", backup.display()))
    };
    if let Err(err) = copy.write_all(&old).and_then(|()| craft_atomic::sync_file(&copy)) {
        return Err(match drop_copy(copy) {
            Ok(()) => failed(&err),
            Err(kept) => failed(&format!("{err}; {kept}")),
        });
    }
    let rewrite = |target: &mut std::fs::File, write: &dyn Fn(&mut std::fs::File) -> std::io::Result<()>| {
        target.rewind()?;
        write(target)?;
        let end = target.stream_position()?;
        target.set_len(end)?;
        craft_atomic::sync_file(target)
    };
    let Err(err) = rewrite(&mut target, &write) else {
        // The new contents are in place; a copy that stays is reported rather than left unsaid.
        return drop_copy(copy).map_err(|kept| failed(&format!("the new contents are written, but {kept}")));
    };
    match rewrite(&mut target, &|target| target.write_all(&old)) {
        Ok(()) => Err(match drop_copy(copy) {
            Ok(()) => failed(&err),
            Err(kept) => failed(&format!("{err}; {kept}")),
        }),
        Err(lost) => Err(failed(&format!("{err}; putting the old contents back failed too ({lost}), so they are kept in {}", backup.display()))),
    }
}

/// After a failed `ReplaceFile`, makes sure a preset is still under `file`'s name. If the old file
/// is there, the new one is dropped. If it was moved aside, it is moved back. If neither is there,
/// the new file holds the only copy, and it takes the name.
/// Returns the error if the new file was to be dropped and couldn't be, so it stays beside `file`.
#[cfg(windows)]
fn settle_failed_swap(file: &Path, tmp: &Path, backup: &Path) -> std::io::Result<()> {
    let present = |path: &Path| std::fs::symlink_metadata(path).is_ok();
    if present(file) || (present(backup) && std::fs::rename(backup, file).is_ok()) {
        std::fs::remove_file(tmp)
    } else {
        let _ = std::fs::rename(tmp, file);
        Ok(())
    }
}

#[cfg(not(windows))]
fn swap_in(
    tmp: &Path,
    file: &Path,
    written: std::io::Result<()>,
    _held: Option<&Held>,
    _write: impl Fn(&mut std::fs::File) -> std::io::Result<()>,
) -> Result<()> {
    replace_with(tmp, file, written)
}

/// Gives the file [`write_file_replacing`] writes the owner, group and mode of the file `old` it
/// replaces, on Linux its access control list and security label, and on macOS all else it carries
/// ([`take_on`]). Where the owner can't be given
/// (only root can give a file away), the new file is this account's, as after a session save. If the
/// group can't be given while the old group had more access than everyone else, the save fails and
/// the old file stays: that access would be lost or go to another group. A group with no more access
/// than the others keeps the mode, whatever group the new file has.
/// Set-id and sticky bits are not carried over. On Windows the one flag permissions
/// carry, read-only, is refused before, and the swap keeps the rest.
#[cfg(unix)]
fn keep_permissions(file: &std::fs::File, old: &Path, replaced: Option<&Held>) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    let Some(Held(held, rules)) = replaced else { return Ok(()) };
    let mode = held.mode() & 0o777;
    // First: the copy it makes also gives the new file a group, which need not be the old one's.
    #[cfg(target_os = "macos")]
    take_on(file, old, held)?;
    let ours = file.metadata()?;
    // Another account's file gets its owner back where this account may give files away. Where it may not,
    // the new file is this account's, as after a session save, with the old group and mode.
    if ours.uid() != held.uid() {
        let _ = std::os::unix::fs::fchown(file, Some(held.uid()), Some(held.gid()));
    }
    let same_group = file.metadata()?.gid() == held.gid() || std::os::unix::fs::fchown(file, None, Some(held.gid())).is_ok();
    // Whoever the old group let in beyond everyone else would be locked out, or another group let in.
    if !same_group && group_has_more_than_others(mode) {
        return Err(std::io::Error::other(GROUP_NOT_KEPT));
    }
    file.set_permissions(std::fs::Permissions::from_mode(mode))?;
    keep_access_rules(file, old, rules, same_group)
}

#[cfg(not(unix))]
fn keep_permissions(_file: &std::fs::File, _old: &Path, _replaced: Option<&Held>) -> std::io::Result<()> {
    Ok(())
}

/// Gives the new, still empty `file` what `old` carries besides its bytes and its mode: access list,
/// extended attributes (the Finder's tags among them), flags and creation date. No safe call reads or
/// sets an access list, so the system copies the whole file: [`std::fs::copy`] onto a file that
/// exists brings everything along. (Onto a free name it makes a clone, which leaves the list behind.)
/// Both files are named by their open handles, so nothing put under their names meanwhile is
/// touched. `old` is read from its end, so none of its bytes come along: there may be no room for
/// them. As on any file made there, the entries the folder hands down are on the new file's list as
/// well. Entries the old file was handed down by another folder, which it was moved out of, are lost:
/// the system doesn't copy those, and no safe call shows that they are there.
///
/// The copy sets the mode first and the list last. So all goes by way of a file without a name, which
/// is made private in between: `file` stays private until it has the whole list, and the caller gives
/// it the mode after that. The copy also hands on the group, so on APFS and Mac OS Extended that file is
/// made in `old`'s folder, where it starts with the group a new file there gets. Elsewhere macOS may keep
/// attributes in a second file it finds by the first one's name, as it does on FAT and exFAT, and that
/// file has no name by then: it is made in the system's temporary folder, and gives `file` the group of
/// that folder. Its name is removed before anything is copied to it, or nothing is.
#[cfg(target_os = "macos")]
fn take_on(file: &std::fs::File, old: &Path, held: &std::fs::Metadata) -> std::io::Result<()> {
    use rustix::fs::{XattrFlags, fgetxattr, fremovexattr, fsetxattr};
    use rustix::io::Errno;
    use std::io::Seek as _;
    use std::os::fd::AsRawFd as _;
    use std::os::macos::fs::FileTimesExt as _;
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
    const QUARANTINE: &str = "com.apple.quarantine";
    let folder = old.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    // Without waiting for a writer, should a FIFO have taken the name: it is refused below.
    let mut old = std::fs::OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open(old)?;
    let found = old.metadata()?;
    if (found.dev(), found.ino()) != (held.dev(), held.ino()) {
        return Err(changed_meanwhile());
    }
    old.seek(std::io::SeekFrom::End(0))?;
    let copy = |from: &std::fs::File, to: &std::fs::File| -> std::io::Result<()> {
        std::fs::copy(format!("/dev/fd/{}", from.as_raw_fd()), format!("/dev/fd/{}", to.as_raw_fd()))?;
        // The bytes of a file the system keeps compressed are among its attributes, and came along.
        to.set_len(0)?;
        (&mut &*to).rewind()
    };
    let volume = rustix::fs::fstatfs(&old)?.f_fstypename.map(|c| c.to_ne_bytes()[0]);
    let scratch = if volume.starts_with(b"apfs\0") || volume.starts_with(b"hfs\0") {
        tempfile::NamedTempFile::new_in(folder)?
    } else {
        tempfile::NamedTempFile::new()?
    };
    // Not `tempfile_in` or `tempfile`, which say nothing when they can't remove the name.
    let (nameless, name) = scratch.into_parts();
    name.close()?;
    copy(&old, &nameless)?;
    nameless.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    copy(&nameless, file)?;
    // The one attribute the system doesn't copy as it is: it may put a quarantine mark of its own on a new
    // file. The new file gets the old one's, or none if that had none.
    let mut mark = [0u8; 4096];
    let kept = match fgetxattr(&old, QUARANTINE, &mut mark[..]) {
        Ok(len) => fsetxattr(file, QUARANTINE, &mark[..len], XattrFlags::empty()),
        Err(Errno::NOATTR) => fremovexattr(file, QUARANTINE),
        Err(err) => Err(err),
    };
    match kept {
        Ok(()) | Err(Errno::NOATTR | Errno::NOTSUP) => {}
        Err(err) => return Err(err.into()),
    }
    // The copy brings the old date of the last change, which would stay on a file nothing is written to, and a
    // creation date no later than that. A volume that keeps no creation date is no reason to refuse the save.
    let mut times = std::fs::FileTimes::new().set_modified(std::time::SystemTime::now());
    if let Ok(created) = held.created() {
        times = times.set_created(created);
    }
    let _ = file.set_times(times);
    Ok(())
}

/// Linux keeps access rules finer than the mode in extended attributes: an access control list
/// (POSIX or NFSv4) and a security label.
#[cfg(target_os = "linux")]
const ACCESS_RULES: [&str; 3] = ["system.posix_acl_access", "system.nfs4_acl", "security.selinux"];

/// What `file` holds for each of [`ACCESS_RULES`], in their order.
#[cfg(target_os = "linux")]
fn access_rules(file: &Path) -> std::io::Result<Vec<Option<Vec<u8>>>> {
    use rustix::io::Errno;
    // An extended attribute holds at most 64 KiB on Linux.
    let mut value = vec![0u8; 64 * 1024];
    let rule = |name| match rustix::fs::getxattr(file, name, &mut value[..]) {
        Ok(len) => Ok(Some(value[..len].to_vec())),
        Err(Errno::NODATA | Errno::NOTSUP) => Ok(None),
        Err(err) => Err(err.into()),
    };
    ACCESS_RULES.into_iter().map(rule).collect()
}

/// No safe call reads an access list on macOS. Changing it moves the file's time of last change,
/// which stands for it here, so a change to anything else about the file counts too. A volume that
/// keeps whole seconds (Mac OS Extended) gives two changes made in one second the same time, so where
/// the file was last changed in the second that is now running, that second is waited out before the
/// time is taken: a later change then moves it. On a network volume that time says nothing: the server
/// may still move it for a file just written.
#[cfg(target_os = "macos")]
fn access_rules(file: &Path) -> std::io::Result<Vec<Option<Vec<u8>>>> {
    use std::os::unix::fs::MetadataExt as _;
    // `MNT_LOCAL` of `<sys/mount.h>`.
    if rustix::fs::statfs(file)?.f_flags & 0x1000 == 0 {
        return Ok(Vec::new());
    }
    let mut now = std::fs::symlink_metadata(file)?;
    let clock = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    if now.ctime_nsec() == 0 && u64::try_from(now.ctime()) == Ok(clock.as_secs()) {
        std::thread::sleep(std::time::Duration::from_secs(1) - std::time::Duration::from_nanos(clock.subsec_nanos().into()));
        now = std::fs::symlink_metadata(file)?;
    }
    Ok(vec![Some(format!("{}.{}", now.ctime(), now.ctime_nsec()).into_bytes())])
}

/// Other Unix systems replace a file in place, so it is never compared with an earlier look at it.
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn access_rules(_file: &Path) -> std::io::Result<Vec<Option<Vec<u8>>>> {
    Ok(Vec::new())
}

/// Each of the `rules` the old file had when it was opened ([`access_rules`]) is given to the new
/// file unless it already has the same: these are the ones [`Held::unchanged`] compares, so a list
/// changed and changed back meanwhile is not copied halfway. If one can't be given, the save fails
/// and the old file stays.
#[cfg(target_os = "linux")]
fn keep_access_rules(file: &std::fs::File, old: &Path, rules: &[Option<Vec<u8>>], same_group: bool) -> std::io::Result<()> {
    let mut ours = vec![0u8; 64 * 1024];
    for (name, rule) in ACCESS_RULES.into_iter().zip(rules) {
        let Some(rule) = rule else { continue };
        if matches!(rustix::fs::fgetxattr(file, name, &mut ours[..]), Ok(n) if ours[..n] == rule[..]) {
            continue;
        }
        // The list's group entry is for the file's group: on another group it would grant
        // that group the old one's access.
        if !same_group && name == "system.posix_acl_access" {
            return Err(std::io::Error::other("the file's group can't be kept, and its access list depends on it"));
        }
        rustix::fs::fsetxattr(file, name, rule, rustix::fs::XattrFlags::empty())?;
    }
    keep_other_attributes(file, old, &ACCESS_RULES)
}

/// The rest of what a file carries in extended attributes on Linux. Every attribute of `old`
/// beyond its access `rules` is given to the new file, and an attribute the new file has that the
/// old one lacks is taken off it: a folder's default access control list is handed down to a new
/// file and would let in someone the old file didn't. A security label is the system's to give,
/// so one the old file lacks is left. If any of this can't be done, the save fails and the old
/// file stays. A file system without extended attributes has none to keep.
#[cfg(target_os = "linux")]
fn keep_other_attributes(file: &std::fs::File, old: &Path, rules: &[&str]) -> std::io::Result<()> {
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
    let held = match read(|buf| listxattr(old, buf)) {
        Ok(names) => names,
        Err(Errno::NOTSUP) => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    let names = |list: &'_ [u8]| list.split(|b| *b == 0).filter(|name| !name.is_empty()).map(<[u8]>::to_vec).collect::<Vec<_>>();
    let held = names(&held);
    for name in held.iter().filter(|name| !rules.iter().any(|rule| rule.as_bytes() == name.as_slice())) {
        let value = read(|buf| getxattr(old, name.as_slice(), buf))?;
        if !read(|buf| fgetxattr(file, name.as_slice(), buf)).is_ok_and(|have| have == value) {
            fsetxattr(file, name.as_slice(), &value, XattrFlags::empty())?;
        }
    }
    let ours = read(|buf| flistxattr(file, buf))?;
    for name in names(&ours).iter().filter(|name| !name.starts_with(b"security.") && !held.contains(name)) {
        fremovexattr(file, name.as_slice())?;
    }
    Ok(())
}

/// On macOS [`take_on`] has given the new file its access list. Other Unix systems replace a file in
/// place ([`write_in_place`]), so it keeps its access rules and only a new file, which has none to
/// copy, comes here.
#[cfg(all(unix, not(target_os = "linux")))]
fn keep_access_rules(_file: &std::fs::File, _old: &Path, _rules: &[Option<Vec<u8>>], _same_group: bool) -> std::io::Result<()> {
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
#[cfg(all(unix, any(test, not(any(target_os = "linux", target_os = "macos")))))]
pub(crate) fn write_in_place(file: &Path, bytes: &[u8], write: impl Fn(&mut std::fs::File, &[u8]) -> std::io::Result<()>) -> Result<()> {
    // The old contents are read to keep a copy of them, so reading the file must be allowed too.
    crate::file_access::check_read(file).map_err(EngineError::Io)?;
    write_in_place_unread(file, bytes, write)
}

/// Opens `file` for [`write_in_place_unread`], which reads and writes it. As a file replaced whole
/// is checked ([`Held`]): only this one regular file is written, never another name of it through
/// a hard link (#1359).
#[cfg(all(unix, any(test, not(any(target_os = "linux", target_os = "macos")))))]
fn open_in_place(file: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::MetadataExt as _;
    let f = std::fs::OpenOptions::new().read(true).write(true).open(file)?;
    let m = f.metadata()?;
    if !m.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    if m.nlink() > 1 {
        return Err(hard_link_export_error());
    }
    Ok(f)
}

/// Whether [`write_in_place_unread`] gets as far as writing `file`: what it refuses before it
/// changes anything. Changes nothing, not even a copy an interrupted save left, which only a save
/// puts back or removes.
#[cfg(all(unix, any(test, not(any(target_os = "linux", target_os = "macos")))))]
fn check_in_place_target(file: &Path) -> Result<()> {
    let failed = |err: std::io::Error| EngineError::Io(format!("{}: {err}", file.display()));
    let target = open_in_place(file).and_then(|f| f.metadata()).map_err(failed)?;
    let backup = saving_backup(file);
    if let Some(record) = saving_copy_record(&backup, &target)?
        && decode_saving_copy(&record).is_none()
    {
        return Err(EngineError::Io(format!("{}: {NOT_A_SAVING_COPY}", backup.display())));
    }
    Ok(())
}

/// [`write_in_place`] for a caller that only writes the file (an export): it need not be allowed
/// to read it. The old contents are still read here to keep the copy, and go nowhere else.
#[cfg(all(unix, any(test, not(any(target_os = "linux", target_os = "macos")))))]
fn write_in_place_unread(file: &Path, bytes: &[u8], write: impl Fn(&mut std::fs::File, &[u8]) -> std::io::Result<()>) -> Result<()> {
    use std::io::{Read as _, Seek as _, Write as _};
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
    let failed = |err: &dyn std::fmt::Display| EngineError::Io(format!("{}: {err}", file.display()));
    let target = open_in_place(file).map_err(|err| failed(&err))?;
    // A save already writing this file is waited for by nobody: this one is refused. Where the file
    // system has no locks, the length set after the write still leaves no older bytes behind.
    if let Err(std::fs::TryLockError::WouldBlock) = target.try_lock() {
        return Err(failed(&"another save of this file is still running"));
    }
    let mut lock = FileLock { file: target };
    let target = &mut lock.file;
    // A save that stopped partway left the old contents beside the file: they go back first, so
    // the copy made below is of a whole file.
    restore_saving_backup(target, file)?;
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
                // rename works on every file system a save can write to, unlike a hard link; a copy
                // that was there was put back or dropped above, or belongs to a file that holds
                // something else now, and this one takes its place.
                let kept = copy.write_all(&record).and_then(|()| craft_atomic::sync_file(&copy)).and_then(|()| std::fs::rename(&name, &backup));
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
        craft_atomic::sync_file(target)
    };
    let Err(err) = rewrite(target, bytes, &write) else {
        return drop_backup(Ok(()));
    };
    match rewrite(target, &old, &|f, contents| f.write_all(contents)) {
        Ok(()) => drop_backup(Err(failed(&err))),
        Err(lost) => Err(failed(&format!("{err}; putting the old contents back failed too ({lost}), so they are kept in {}", backup.display()))),
    }
}

/// The name [`write_in_place`] keeps a whole, synced copy of a file's old contents under while it
/// writes the file. It exists only while a save runs, or after one stopped partway.
#[cfg(unix)]
fn saving_backup(file: &Path) -> PathBuf {
    name_beside(render::LONGEST_NAME, file, ".old-while-saving")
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
#[cfg(all(unix, any(test, not(any(target_os = "linux", target_os = "macos")))))]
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
pub fn recover_interrupted_save(path: impl AsRef<Path>) -> Result<()> {
    let named = path.as_ref();
    let file = followed_link(named)?;
    if std::fs::symlink_metadata(saving_backup(&file)).is_err() {
        return Ok(());
    }
    crate::file_access::check_write(named).map_err(EngineError::Io)?;
    crate::file_access::check_read(named).map_err(EngineError::Io)?;
    let failed = |err: &dyn std::fmt::Display| EngineError::Io(format!("{}: {err}", file.display()));
    let target = std::fs::OpenOptions::new().read(true).write(true).open(&file).map_err(|err| failed(&err))?;
    // The same checks as a save: only this one regular file is written back.
    let m = target.metadata().map_err(|err| failed(&err))?;
    if !m.is_file() || std::os::unix::fs::MetadataExt::nlink(&m) > 1 {
        return Err(failed(&"not a single regular file, so the copy an interrupted save kept is not put back"));
    }
    match target.try_lock() {
        // The save that made the copy is still running and removes it itself.
        Err(std::fs::TryLockError::WouldBlock) => Ok(()),
        // Where the file system has no locks, the copy is settled anyway, as a save goes ahead.
        Ok(()) | Err(std::fs::TryLockError::Error(_)) => restore_saving_backup(&mut FileLock { file: target }.file, &file),
    }
}

/// No save on these systems writes a file in place, so there is nothing to put back.
#[cfg(not(unix))]
pub fn recover_interrupted_save(_path: impl AsRef<Path>) -> Result<()> {
    Ok(())
}

/// Removes a copy [`write_in_place`] left beside `file` once that file has been replaced by another
/// or is gone, so the copy is never written over the new one. `file` is locked meanwhile, as a save
/// in place locks it, so no such save puts its own copy under the name between the look and the
/// removal. The copy stays while another holds that lock, and where `file` can't be opened to take it.
#[cfg(unix)]
fn discard_saving_copy(file: &Path) -> Result<()> {
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
    let _lock = match std::fs::OpenOptions::new().write(true).custom_flags(O_NONBLOCK).open(file) {
        Ok(target) => match target.try_lock() {
            Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
            // Where the file system has no locks, the copy is settled anyway, as a save goes ahead.
            Ok(()) | Err(std::fs::TryLockError::Error(_)) => Some(FileLock { file: target }),
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Ok(()),
    };
    let backup = saving_backup(file);
    match std::fs::symlink_metadata(&backup) {
        Ok(m) if m.is_file() && m.nlink() <= 1 => {
            // Only a copy this save made is removed: a file of the user's that has this name is left alone.
            let record = crate::file_access::check_read(&backup).ok().and_then(|()| std::fs::read(&backup).ok());
            let Some((dev, ino, ..)) = record.as_deref().and_then(decode_saving_copy) else {
                return Ok(());
            };
            // A copy for the very file under the name still guards it: an older version, which writes in place, can
            // be writing the file just swapped in. It stays too if that can't be told.
            let guards = match std::fs::symlink_metadata(file) {
                Ok(now) => (now.dev(), now.ino()) == (dev, ino),
                Err(err) => err.kind() != std::io::ErrorKind::NotFound,
            };
            if guards {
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

/// Why a file under a copy's name is refused when it is not a copy [`write_in_place`] kept.
#[cfg(unix)]
const NOT_A_SAVING_COPY: &str = "not a copy this SoundCraft kept while saving; move it away to save again";

/// What is in the file `backup`, the name of the copy kept for the file `target`: `None` when nothing
/// is there. Refused, as a save is, when it is not a single regular file that this user may read, of
/// the account SoundCraft runs as or of `target`'s owner, that no group or others may write unless
/// they may write `target` too. Changes nothing.
#[cfg(unix)]
fn saving_copy_record(backup: &Path, target: &std::fs::Metadata) -> Result<Option<Vec<u8>>> {
    use std::os::unix::fs::MetadataExt as _;
    let failed = |err: &dyn std::fmt::Display| EngineError::Io(format!("{}: {err}", backup.display()));
    let held = match std::fs::symlink_metadata(backup) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(failed(&err)),
    };
    // Only a plain file this save made is trusted, never a link planted under its name.
    if !held.is_file() || held.nlink() > 1 {
        return Err(failed(&"left by an interrupted save, but not a single regular file; move it away to save again"));
    }
    // A save makes its copy private, as the account SoundCraft runs as, so that nobody else chooses what is
    // written back. The file's owner can write the file anyway, and some volumes report one owner and mode
    // for every file, whoever made it.
    if held.uid() != rustix::process::geteuid().as_raw() && held.uid() != target.uid() {
        return Err(failed(&"left by an interrupted save, but not by this account; move it away to save again"));
    }
    if held.mode() & !target.mode() & 0o022 != 0 || (held.mode() & 0o020 != 0 && held.gid() != target.gid()) {
        return Err(failed(&"left by an interrupted save, but others may have changed it; move it away to save again"));
    }
    crate::file_access::check_read(backup).map_err(EngineError::Io)?;
    std::fs::read(backup).map(Some).map_err(|err| failed(&err))
}

/// With `target`, the opened `file`, locked: if a copy [`write_in_place`] kept is beside it, and
/// the file is still the one it was made for and holds the start of a version, writes the old
/// contents back and syncs them. The copy is removed, but not after a refusal, nor beside a file
/// that holds something else, which stays as it is.
#[cfg(unix)]
fn restore_saving_backup(target: &mut std::fs::File, file: &Path) -> Result<()> {
    use std::io::{Read as _, Seek as _, Write as _};
    use std::os::unix::fs::MetadataExt as _;
    let backup = saving_backup(file);
    let failed = |err: &dyn std::fmt::Display| EngineError::Io(format!("{}: {err}", backup.display()));
    let now = target.metadata().map_err(|err| failed(&err))?;
    let Some(record) = saving_copy_record(&backup, &now)? else { return Ok(()) };
    let Some((dev, ino, old, new)) = decode_saving_copy(&record) else {
        return Err(failed(&NOT_A_SAVING_COPY));
    };
    let drop_copy = || {
        std::fs::remove_file(&backup).map_err(|err| failed(&err))?;
        sync_dir(file.parent().unwrap_or(Path::new("")));
        Ok(())
    };
    // Since replaced by another file (deleted and saved again, or saved over by rename): the copy
    // guards nothing now.
    if (now.dev(), now.ino()) != (dev, ino) {
        return drop_copy();
    }
    // A file longer than both versions is neither of them nor the start of one, so no more is read
    // than one byte past the longer.
    let most = old.len().max(new.len()) as u64;
    let mut current = Vec::new();
    target.rewind().and_then(|_| (&*target).take(most + 1).read_to_end(&mut current)).map_err(|err| failed(&err))?;
    // Whole as it was, or whole as saved (the save got that far, but not to removing the copy).
    if current == old || current == new {
        return drop_copy();
    }
    // A save stopped partway leaves the start of what it was writing, with zeros where a power cut
    // lost some of it. Anything else was put there since then.
    let start_of = |whole: &[u8]| current.len() <= whole.len() && current.iter().zip(whole).all(|(now, was)| now == was || *now == 0);
    if !start_of(new) && !start_of(old) {
        return Ok(());
    }
    let restored = (|| {
        target.set_len(0)?;
        target.rewind()?;
        target.write_all(old)?;
        craft_atomic::sync_file(target)
    })();
    restored.map_err(|err| {
        EngineError::Io(format!("{}: putting back the contents an interrupted save kept in {} failed: {err}", file.display(), backup.display()))
    })?;
    drop_copy()
}

#[cfg(test)]
pub(crate) mod access_for_tests {
    /// A new folder `name` in `dir` where this user may read, write, make and delete files but not
    /// change who may, as in a shared folder with "Change" rights. The owner of a file may do that
    /// anyway, unless the list has an entry for the owner (`S-1-3-4`).
    #[cfg(windows)]
    pub(crate) fn folder_without_change_of_access(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
        let folder = dir.join(name);
        std::fs::create_dir(&folder).unwrap();
        // The account is named by its SID, which is ASCII whatever the console's code page is.
        let out = std::process::Command::new("whoami").args(["/user", "/fo", "csv", "/nh"]).output().unwrap();
        let line = String::from_utf8_lossy(&out.stdout);
        let sid = line.trim().rsplit(',').next().unwrap_or_default().trim_matches('"');
        assert!(sid.starts_with("S-1-"), "whoami gave no SID: {line}");
        let icacls =
            |path: &std::path::Path, args: &[&str]| std::process::Command::new("icacls").arg(path).args(args).output().unwrap().status.success();
        // On some machines a new folder has entries of its own for the administrators and the system, which would let an
        // administrator change the list all the same. They go first: after the next call nobody may take them out.
        assert!(icacls(&folder, &["/remove:g", "*S-1-5-32-544", "*S-1-5-18"]), "icacls could not take the administrators out");
        assert!(
            icacls(&folder, &["/inheritance:r", "/grant:r", &format!("*{sid}:(OI)(CI)M"), "*S-1-3-4:(OI)(CI)M"]),
            "icacls could not set the access list"
        );
        // Tried the way a save does it, which is what the tests need: another program may be let through where the
        // swap isn't.
        let [old, new, aside] = ["old", "new", "aside"].map(|name| folder.join(name));
        std::fs::write(&old, "").unwrap();
        std::fs::write(&new, "").unwrap();
        let swapped = super::swap_files(&old, &new, &aside).map_err(|err| err.kind());
        assert_eq!(swapped, Err(std::io::ErrorKind::PermissionDenied), "a file in the folder should not be swappable");
        std::fs::remove_file(&old).unwrap();
        std::fs::remove_file(&new).unwrap();
        folder
    }
}

/// The names [`write_file_replacing`] tries, in order, for the file it writes beside `file`.
/// They leave two bytes free: on a disk with no place for a file's attributes, macOS keeps them in
/// a second file named "._" and the first one's name.
pub(crate) fn temp_names(file: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    let (file, pid) = (file.to_path_buf(), std::process::id());
    (0..8).map(move |n| name_beside(render::LONGEST_NAME - "._".len(), &file, &format!(".{pid}-{n}.part")))
}

/// "~" and 16 digits that tell a name cut short from others that start the same: FNV-1a over all of its bytes, so the
/// same in every run.
fn name_mark(name: &[u8]) -> String {
    let number = name.iter().fold(0xcbf2_9ce4_8422_2325_u64, |n, b| (n ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3));
    format!("~{number:016x}")
}

/// `file`'s name with `ending` added, for a file kept beside it. A name too long to take the
/// ending is cut short and told apart by a number made from the whole name, so a file whose name
/// is near the longest a file system allows can still be written. The number is the same in every
/// run: a later run finds what an earlier one kept under such a name. A name that already ends the
/// way a shortened one does gets a number of its own, so two files never share a name here: the
/// copy kept for one would be taken for the other's, and removed. That number is the same in
/// capitals and small letters, which name one file on a disk that ignores case; on a disk that
/// doesn't, the name before the number still tells the files apart. That holds only for a name
/// of valid UTF-8 that stays whole in front of the number. Any other name (one cut short, or with
/// bytes that are no text) gets its number from its exact bytes, as a long name does, since
/// what is left of it in front of the number can't tell it from another. The name is `longest`
/// bytes at most.
fn name_beside(longest: usize, file: &Path, ending: &str) -> PathBuf {
    let room = longest.saturating_sub(ending.len());
    // Capital digits count too: some disks take both spellings for one name.
    let ends_as_shortened = |name: &OsStr| {
        let end = name.as_encoded_bytes().last_chunk::<17>();
        end.is_some_and(|[mark, number @ ..]| *mark == b'~' && number.iter().all(u8::is_ascii_hexdigit))
    };
    let mut name = match file.file_name() {
        Some(name) if name.len() > room || ends_as_shortened(name) => {
            // The name stays whole in front of the number (the mark is "~" and 16 digits) only when it leaves room for it.
            let whole = name.len().saturating_add(1 + 16) <= room;
            let spelled = match name.to_str() {
                // Not `fold_case`: a copy left by an older version is looked for by the name it gave.
                Some(text) if whole => text.to_lowercase().into(),
                _ => name.to_os_string(),
            };
            let mark = name_mark(spelled.as_encoded_bytes());
            let name = name.to_string_lossy();
            let mut end = room.saturating_sub(mark.len()).min(name.len());
            while !name.is_char_boundary(end) {
                end -= 1;
            }
            file.with_file_name(format!("{}{mark}", &name[..end])).into_os_string()
        }
        _ => file.as_os_str().to_os_string(),
    };
    name.push(ending);
    PathBuf::from(name)
}

#[cfg(any(unix, windows))]
fn hard_link_export_error() -> std::io::Error {
    std::io::Error::other("refusing to overwrite a hard-linked file; choose a new export path")
}

/// Unpack a bundle: the one `.scraft` at its top level and the files beside it, by relative path.
fn read_bundle(bytes: &[u8], limits: BundleLimits) -> Result<(String, std::collections::HashMap<String, Vec<u8>>)> {
    craft_scraft_format::read_bundle(
        bytes,
        craft_scraft_format::BundleLimits { entries: limits.entries, bytes: limits.bytes, session_bytes: session_limit() },
    )
    .map_err(|error| EngineError::Io(error.to_string()))
}

/// Whether a record pass would record audio: [`plan_takes`] makes a take for a record-enabled,
/// active audio track that doesn't record its own output ([`refused_takes`]). Any other kind keeps
/// its record button (a basic folder's may come from a session file) but records no audio, so it
/// does not make the pass an audio one.
pub fn records_audio(e: &Engine) -> bool {
    take_inputs(e.session(), 0).next().is_some()
}

/// The zero-based input channel the take of `t` starts at: the one its hardware input route names, else 0.
fn input_start(t: &soundcraft_model::Track) -> usize {
    match &t.mixer.input {
        soundcraft_model::Route::Hardware(h) => crate::no_input::recorded_input_start(h),
        _ => 0,
    }
}

/// The first record-enabled audio track whose input channels do not all exist on a device with
/// `input_channels` ([`plan_takes`] refuses such a track), with its name and the number
/// of input channels it needs ("In 3" on a mono track needs 3). A bus or no input needs none.
pub fn track_beyond_input(e: &Engine, input_channels: usize) -> Option<(String, usize)> {
    record::audio_takes(e.session())
        .filter(|t| !matches!(t.mixer.input, soundcraft_model::Route::None | soundcraft_model::Route::Bus(_)))
        .map(|t| (t.name.clone(), input_start(t).saturating_add(t.channels())))
        .find(|(_, needed)| *needed > input_channels)
}

/// A record-enabled track whose input names a channel the open input does not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingInput {
    pub track: String,
    /// The track's input channels (0-based) the input does not have.
    pub missing: Vec<usize>,
    /// The channels the open input has.
    pub available: usize,
    /// The channels the track has.
    pub width: usize,
}

impl MissingInput {
    /// Whether the track is too wide for every input path of the open input, so that choosing another one can't help.
    /// A one-channel input records on every channel of a track that starts at In 1.
    pub fn no_input_fits(&self) -> bool {
        self.available != 1 && self.width > self.available
    }
}

impl std::fmt::Display for MissingInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inputs: Vec<String> = self.missing.iter().map(|i| format!("In {}", i.saturating_add(1))).collect();
        write!(f, "the track \"{}\" records {}, but the audio input has {} channel(s)", self.track, inputs.join(", "), self.available)
    }
}

/// The record-enabled audio tracks, each with what it records ([`take_inputs`]) and a new take file
/// `<track>_<NN>.wav` in the `Audio Files` of the session's folder (`unsaved_dir` until it is saved).
/// A track whose input names a channel beyond the open input's `input_channels` is refused, never
/// recorded from another channel.
/// A name whose first file or any later part is already there, or is played by a source whose file
/// is missing from that folder, is skipped; an error names the track
/// when none of the 1,000 names after the session's sources is free.
pub fn plan_takes(e: &Engine, unsaved_dir: &Path, input_channels: usize) -> Result<Vec<(TrackId, TakePlan, PathBuf)>> {
    let dir = e.path.as_deref().and_then(|p| Path::new(p).parent()).unwrap_or(unsaved_dir);
    let s = e.session();
    let take_no = s.sources.len() + 1;
    let mut existing: Vec<String> = std::fs::read_dir(dir.join("Audio Files"))
        .map(|entries| entries.filter_map(|e| e.ok()?.file_name().into_string().ok()).collect())
        .unwrap_or_default();
    let named = named_files(e, dir);
    existing.extend(named.iter().cloned());
    // Names given to tracks earlier in this plan: two names can sanitize alike ("Vox?", "Vox!").
    let mut chosen: Vec<String> = Vec::new();
    let mut plan = Vec::new();
    for (t, from) in take_inputs(s, input_channels) {
        if let TakePlan::Input(inputs) = &from {
            let missing: Vec<usize> = inputs.iter().copied().filter(|&i| i >= input_channels && i != crate::no_input::NO_INPUT_CHANNEL).collect();
            if !missing.is_empty() {
                return Err(EngineError::MissingInput(MissingInput {
                    track: t.name.clone(),
                    missing,
                    available: input_channels,
                    width: t.channels(),
                }));
            }
        }
        // With room for the number of the take's later files too ([`take_part`]), so a long recording can go on.
        let name = sanitize_name(&t.name);
        let file = |n: usize| dir.join("Audio Files").join(format!("{}_{n:02}.wav", fit_name(&name, &format!("_{n:02}-999.wav"))));
        // A name is free only when neither its first file nor any later part of a take by that
        // name is there: an unused first file is deleted while a part kept as a clip's source
        // stays, and the recorder can't go on into a part that exists.
        let taken = |p: &Path| p.file_name().and_then(OsStr::to_str).is_some_and(|n| chosen.contains(&fold_case(n)) || named.contains(&fold_case(n)));
        let path = (take_no..take_no + 1_000).map(file).find(|p| !p.exists() && !has_take_parts(&existing, p) && !taken(p)).ok_or_else(|| {
            EngineError::Io(format!("no free take file name for the track \"{}\" in {}", t.name, dir.join("Audio Files").display()))
        })?;
        chosen.extend(path.file_name().and_then(OsStr::to_str).map(fold_case));
        plan.push((t.id, from, path));
    }
    Ok(plan)
}

/// The names of the files that the open session, the one last saved and those Undo and Redo can bring
/// back play from the `Audio Files` folder of `dir` (the session's folder), as [`fold_case`] gives
/// them. One that isn't on disk is missing, not free: a new file of that name there would play in its
/// place. A source whose file is in another folder (a missing one still looked for in the folder the
/// session was saved from) keeps no name here.
fn named_files(e: &Engine, dir: &Path) -> std::collections::HashSet<String> {
    // The versions share most of their files and folders, so each path is put together once.
    let mut paths = std::collections::HashSet::new();
    let mut others: std::collections::HashMap<&Path, std::collections::HashSet<&str>> = std::collections::HashMap::new();
    for s in std::iter::once(e.session()).chain(e.kept_docs()) {
        // An older version can be from before Save As, with its files beside the session it was then,
        // or from before the first save, when only a file with a full path is on disk.
        let open = std::ptr::eq(s, e.session());
        let own = open || s.folder.as_deref() == Some(dir);
        let mut other = s.folder.as_deref().filter(|_| !own).map(|folder| others.entry(folder).or_default());
        for src in s.sources.iter().filter(|src| !linked(src)) {
            if own || Path::new(&src.path).is_absolute() {
                paths.insert(std::borrow::Cow::Borrowed(src.path.as_str()));
            } else if let Some(other) = &mut other {
                other.insert(src.path.as_str());
            }
        }
    }
    for (folder, files) in others {
        // A relative folder is taken from the one this program runs in, not from `dir`.
        let folder = std::path::absolute(Path::new(".").join(folder)).unwrap_or_else(|_| folder.to_path_buf());
        paths.extend(files.into_iter().map(|file| std::borrow::Cow::Owned(folder.join(file).to_string_lossy().into_owned())));
    }
    // Hundreds of files share a folder, and looking one up goes to the disk. A path ending in `.`,
    // `..` or a separator names a folder, not a file in it, and keeps no name. For the others the
    // answer is that of the folder alone: it is asked of the folder with an ordinary file name, as
    // looking up the stored path itself refuses some names (`Aux.wav`, `...`) that an ordinary file
    // of the same folder is not refused for, and those must not decide for the folder. The folder is
    // told by the text before the file name, separator included (`/` is the root, not the folder
    // `dir` holds).
    let mut folders = std::collections::HashMap::new();
    let mut here = |path: &str| {
        let (folder, name) = path.rsplit_once(['/', '\\']).map_or(("", path), |(folder, name)| (&path[..folder.len() + 1], name));
        // A name with a drive in front (`C:take.wav`) is in that drive's folder, not in `dir`'s.
        let (folder, name) = match name.as_bytes() {
            [drive, b':', ..] if drive.is_ascii_alphabetic() => (&path[..path.len() - name.len() + 2], &name[2..]),
            _ => (folder, name),
        };
        if matches!(name, "" | "." | "..") {
            return false;
        }
        *folders.entry(folder.to_owned()).or_insert_with(|| in_audio_files(dir, &format!("{folder}probe.wav")))
    };
    paths.into_iter().filter(|path| here(path)).filter_map(|path| file_name(&path)).collect()
}

/// Whether `file`, a path a session stores (a relative one is taken from `dir`, the session's
/// folder), is directly in the `Audio Files` folder of `dir`. The text of the paths is compared
/// first, as [`fold_case`] gives it, after resolving `.` and `..`, with `\` separating folders on
/// every system as when the file is opened: the folder may be gone. A path that names the folder
/// another way ([`leads_to_audio_files`]) counts too.
fn in_audio_files(dir: &Path, file: &str) -> bool {
    let normal = |path: &Path| {
        let full = std::path::absolute(Path::new(".").join(path)).unwrap_or_else(|_| path.to_path_buf());
        let mut out = PathBuf::new();
        for part in full.components() {
            match part {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    out.pop();
                }
                part => out.push(part),
            }
        }
        fold_case(&out.to_string_lossy())
    };
    let text = normal(&dir.join(file.replace('\\', std::path::MAIN_SEPARATOR_STR)));
    let audio_dir = normal(&dir.join("Audio Files"));
    Path::new(&text).parent() == Some(Path::new(&audio_dir)) || leads_to_audio_files(dir, file)
}

/// Whether the stored path `file` reaches the `Audio Files` folder of `dir` under another name, such
/// as through a link. Only a path that opening the session would follow is looked up
/// ([`stored_path`]), and only when none of its links leads to another computer. Where
/// automation roots are in force and don't cover the folder, its files keep their names.
#[cfg(not(target_arch = "wasm32"))]
fn leads_to_audio_files(dir: &Path, file: &str) -> bool {
    let dir = std::path::absolute(Path::new(".").join(dir)).unwrap_or_else(|_| dir.to_path_buf());
    let Ok(path) = stored_path(file, &dir.join("session.scraft")) else { return false };
    let Some(folder) = path.parent() else { return false };
    // Without the folder it can't be told whether it is `Audio Files`, and a name kept for nothing
    // only skips a free one.
    let covered = |folder: &Path| crate::file_access::check_read(folder).is_ok();
    if !covered(folder) {
        return true;
    }
    if !may_look_up_in(folder, &[&dir]) {
        return false;
    }
    let audio_files = folder.file_name().and_then(OsStr::to_str).is_some_and(|name| fold_case(name) == "audio files");
    // `Audio Files` itself can be gone, or be a link to a folder of another name.
    same_path(folder, &dir.join("Audio Files")) || audio_files && folder.parent().is_some_and(|parent| !covered(parent) || same_path(parent, &dir))
}

/// The browser has no folders.
#[cfg(target_arch = "wasm32")]
fn leads_to_audio_files(_: &Path, _: &str) -> bool {
    false
}

/// The name of the file at the stored `path`, as [`fold_case`] gives it.
fn file_name(path: &str) -> Option<String> {
    path.rsplit(['/', '\\']).next().map(fold_case)
}

/// A file name as take names are compared: lowercased and in its composed Unicode form (NFC) on every system, as the
/// folder may be on a volume that ignores case, or, as on a Mac, finds a file by either form of its name (`한` as one
/// character or as its three letters), whatever the system. Where they matter, that only skips a free name.
pub(crate) fn fold_case(name: &str) -> String {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(&name.to_lowercase()).into_owned()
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

/// The end of the name of the folder an AAF's separate audio files are in, beside the AAF: `Song Audio Files` for
/// `Song.aaf`.
const AAF_AUDIO_FOLDER: &str = " Audio Files";

/// Whether the real path `folder` is an AAF's audio folder ([`AAF_AUDIO_FOLDER`]) directly inside the real path `dir`.
fn is_aaf_audio_folder(folder: &Path, dir: &Path) -> bool {
    folder.parent() == Some(dir) && folder.file_name().and_then(OsStr::to_str).is_some_and(|name| name.ends_with(AAF_AUDIO_FOLDER))
}

/// The real path of the AAF's audio folder `name` in `dir`, itself a real path. A link is refused by its own entry,
/// before anything looks up where it leads.
fn aaf_audio_folder(dir: &Path, name: &OsStr) -> Option<PathBuf> {
    let folder = dir.join(name);
    if !is_aaf_audio_folder(&folder, dir) || crate::file_access::names_no_file(name) || !std::fs::symlink_metadata(&folder).is_ok_and(|m| m.is_dir())
    {
        return None;
    }
    crate::file_access::check_read_canonical(&folder).ok()?;
    std::fs::canonicalize(&folder).ok().filter(|folder| is_aaf_audio_folder(folder, dir))
}

/// Checks that `path` is a file directly inside the media folder `media_dir`, or, with `audio_folders` (WAV or AIFF),
/// inside an AAF's audio folder in it, once both are canonical (symlinks resolved), so a plan handed to an import
/// cannot name media elsewhere. A link to another computer is refused from its text, before it is followed.
pub(crate) fn check_in_media_dir(path: &Path, media_dir: &Path, audio_folders: bool) -> Result<()> {
    // As before the read: the file's own entry can be a link, judged before anything looks up where it leads.
    crate::file_access::check_read(path).map_err(EngineError::Io)?;
    let dir = std::fs::canonicalize(media_dir).map_err(|e| EngineError::Io(format!("media folder {}: {e}", media_dir.display())))?;
    let outside = || EngineError::Io(format!("{} is outside the media folder {}", path.display(), dir.display()));
    // Without read roots, as in the window, the check above lets every link through.
    if !crate::file_access::links_stay_on_disk(path, &[media_dir, &dir]) {
        return Err(outside());
    }
    let file = std::fs::canonicalize(path).map_err(|e| EngineError::Io(format!("{}: {e}", path.display())))?;
    if !file.parent().is_some_and(|folder| folder == dir || audio_folders && is_aaf_audio_folder(folder, &dir)) {
        return Err(outside());
    }
    Ok(())
}

/// Whether the linked PCM file at `path` in the media folder is there. A name that can't be a file, or a link that
/// leads off this computer, isn't looked up.
pub(crate) fn is_there(path: &Path) -> bool {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else { return false };
    #[cfg(not(target_arch = "wasm32"))]
    if !may_look_up_in(path, &[folder]) {
        return false;
    }
    let _ = folder;
    !crate::file_access::names_no_file(name) && path.is_file()
}

/// The media folder of an AAF import, checked and resolved once for all the plan's sources: on a
/// network folder each lookup is a round trip.
pub(crate) struct MediaFolder {
    text: String,
    given: PathBuf,
    real: PathBuf,
}

impl MediaFolder {
    pub(crate) fn new(media_dir: &str) -> Result<Self> {
        crate::file_access::check_read(media_dir).map_err(EngineError::Io)?;
        let given = std::path::absolute(media_dir).map_err(|e| EngineError::Io(format!("media folder {media_dir}: {e}")))?;
        let real = std::fs::canonicalize(media_dir).map_err(|e| EngineError::Io(format!("media folder {media_dir}: {e}")))?;
        Ok(Self { text: media_dir.to_owned(), given, real })
    }
}

/// `path`, a file in `media_dir` as a caller's plan names it, rebuilt from the folder as given
/// (made absolute) and the file's name. The plan may name the folder another way: as its real path
/// (which preview hands back, and which on a mapped drive names the share the local scope refuses
/// as text), in another case, or through a link. A folder that names another computer or a device,
/// or is reached through a link to one (other than the media folder's own share), is refused from
/// that text; any other is looked up and must be the media folder itself or an AAF's
/// audio folder in it. One named directly in the media folder is found as preview finds it ([`aaf_audio_folder`]).
/// [`check_in_media_dir`] still checks the rebuilt path's real folder.
pub(crate) fn media_file_path(path: &str, media_dir: &MediaFolder) -> Result<String> {
    let MediaFolder { text, given, real } = media_dir;
    let outside = || EngineError::Io(format!("{path} is outside the media folder {text}"));
    let (Some(folder), Some(name)) = (Path::new(path).parent(), Path::new(path).file_name()) else { return Err(outside()) };
    if folder != given && folder != real {
        let within = |dir: &Path| is_aaf_audio_folder(folder, dir);
        if let Some(inside) = folder.file_name().filter(|_| within(given) || within(real)) {
            aaf_audio_folder(real, inside).ok_or_else(outside)?;
            return Ok(given.join(inside).join(name).to_string_lossy().into_owned());
        }
        crate::file_access::refuse_network_and_device(folder).map_err(|_| outside())?;
        if !crate::file_access::links_stay_on_disk(folder, &[given, real]) {
            return Err(outside());
        }
        let found = std::fs::canonicalize(folder).map_err(|_| outside())?;
        if found != *real {
            let inside = found.file_name().filter(|_| is_aaf_audio_folder(&found, real)).ok_or_else(outside)?;
            return Ok(given.join(inside).join(name).to_string_lossy().into_owned());
        }
    }
    Ok(given.join(name).to_string_lossy().into_owned())
}

/// Refuses a WAV that ends before its audio does, such as one that was copied only in part: its header still tells the
/// whole length.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn check_whole_wav(path: &Path) -> Result<()> {
    use std::io::Seek;
    let named = |e: &dyn std::fmt::Display| EngineError::Io(format!("{}: {e}", path.display()));
    let mut file = std::io::BufReader::new(std::fs::File::open(path).map_err(|e| named(&e))?);
    // It stops where the audio begins.
    let size = soundcraft_interchange::aaf::wav_info(&mut file).map_err(|e| named(&e))?.bytes;
    let begins = file.stream_position().map_err(|e| named(&e))?;
    let there = file.get_ref().metadata().map_err(|e| named(&e))?.len().saturating_sub(begins);
    if there < size {
        return Err(named(&format!("the file is cut short, with {there} of the {size} bytes of its audio")));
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
    let real = std::fs::canonicalize(path).map_err(|e| EngineError::Io(e.to_string()))?;
    // Its real path: on a mapped drive that names the share, which the local scope allows from here.
    crate::file_access::check_read_canonical(&real).map_err(EngineError::Io)?;
    if !real.is_file() || !Path::new(media_dir).is_dir() {
        return Err(EngineError::Io("choose an AAF file and its media folder".into()));
    }
    let file = std::fs::File::open(&real).map_err(|e| EngineError::Io(e.to_string()))?;
    // The path as given, made absolute, is what an import opens again: on a mapped drive the real
    // path names the share, which the local scope refuses as text.
    let given = std::path::absolute(path).map_err(|e| EngineError::Io(e.to_string()))?;
    Ok((file, given))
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
/// are opened; every referenced PCM file must be named in that folder (exact name, no search), or, when it
/// is the AAF's own folder, in the AAF's audio folder there ([`BesideAaf`]). MXF recordings are only
/// named, not looked for.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_aaf_plan(path: &str, media_dir: &str, composition: Option<&str>, session_rate: Option<u32>) -> Result<Value> {
    use soundcraft_interchange::aaf::{AafOptions, read_aaf, read_turnover_from};
    use std::io::Seek;
    let (mut file, aaf) = open_aaf(path, media_dir)?;
    if file.metadata().map_err(|e| EngineError::Io(e.to_string()))?.len() > 512 * 1024 * 1024 {
        return Err(EngineError::Io("choose an AAF file (at most 512 MiB) and its media folder".into()));
    }
    let base = aaf.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = aaf.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let options = AafOptions { composition, base_dir: &base, default_name: &stem, session_rate };
    let mut media = BesideAaf::new(&aaf, media_dir)?;
    let reader = file.try_clone().map_err(|e| EngineError::Io(e.to_string()))?;
    let plan = match read_turnover_from(reader, &options, &mut media) {
        Ok(plan) => Ok(plan),
        Err(why) => {
            // The older WAV reader can still accept some files. A clone shares its position
            // with the authorized handle, so rewind before trying that reader.
            file.rewind().map_err(|e| EngineError::Io(e.to_string()))?;
            read_aaf(std::io::BufReader::new(file), &options, &mut media).map_err(|_| why)
        }
    };
    let plan = plan.map_err(|e| EngineError::Io(e.to_string()))?;
    serde_json::to_value(plan).map_err(|e| EngineError::Io(e.to_string()))
}

/// Resolves the locators of an AAF by file name in `media_dir` ([`LocalMedia`]). When that is the AAF's
/// own folder, each file is also looked for in the audio folder beside the AAF: the one its locator
/// names, which stays right when the AAF is renamed, or the one named after the AAF.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct BesideAaf {
    /// Canonical.
    media_dir: PathBuf,
    /// The name of the folder named after the AAF, when `media_dir` is where the AAF is.
    audio_folder: Option<String>,
}

#[cfg(not(target_arch = "wasm32"))]
impl BesideAaf {
    /// For the AAF at `aaf` and the media folder chosen for it.
    pub(crate) fn new(aaf: &Path, media_dir: &str) -> Result<Self> {
        let media_dir = std::fs::canonicalize(media_dir).map_err(|e| EngineError::Io(e.to_string()))?;
        let beside = std::fs::canonicalize(aaf.parent().unwrap_or(Path::new(""))).is_ok_and(|own| own == media_dir);
        let audio_folder = beside.then(|| format!("{}{AAF_AUDIO_FOLDER}", aaf.file_stem().unwrap_or_default().to_string_lossy()));
        Ok(Self { media_dir, audio_folder })
    }

    /// The audio folder `name` in the media folder, unless it is a link or leads elsewhere.
    fn folder(&self, name: &str) -> Option<LocalMedia> {
        Some(LocalMedia { media_dir: Some(aaf_audio_folder(&self.media_dir, OsStr::new(name))?) })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl soundcraft_interchange::aaf::MediaResolver for BesideAaf {
    fn resolve(&mut self, locator: &Path) -> std::result::Result<soundcraft_interchange::aaf::MediaInfo, soundcraft_interchange::aaf::MediaError> {
        use soundcraft_interchange::aaf::MediaError;
        let mut chosen = LocalMedia { media_dir: Some(self.media_dir.clone()) };
        let Some(after_aaf) = &self.audio_folder else { return chosen.resolve(locator) };
        // The folder the locator names comes first: a file of the same name beside the AAF is another one.
        // Off Windows a backslash can be part of a folder's name, so the whole name between slashes is tried before its end.
        let folders = locator.to_str().map(|text| [text.rsplit('/').nth(1), text.rsplit(['/', '\\']).nth(1)]);
        // Where a file found nowhere belongs: in the first of these folders that is there.
        let mut belongs = None;
        if let Some(mut folder) = folders.into_iter().flatten().flatten().find_map(|name| self.folder(name)) {
            match folder.resolve(locator) {
                Err(MediaError::Missing(there)) => belongs = Some(there),
                found => return found,
            }
        }
        match chosen.resolve(locator) {
            Err(MediaError::Missing(path)) => match self.folder(after_aaf).map(|mut folder| folder.resolve(locator)) {
                None => Err(MediaError::Missing(belongs.unwrap_or(path))),
                Some(Err(MediaError::Missing(there))) => Err(MediaError::Missing(belongs.unwrap_or(there))),
                Some(found) => found,
            },
            found => found,
        }
    }

    /// Converting needs the whole file in memory.
    fn converts(&self, wav: &soundcraft_interchange::Media, rate: u32) -> bool {
        fits_whole(wav.frames, wav.channels, wav.sample_rate, rate)
    }
}

/// Resolves AAF locators to local WAV and AIFF files, optionally relinking by exact file name.
#[cfg(not(target_arch = "wasm32"))]
pub struct LocalMedia {
    /// Canonical relink folder. `None` keeps the locator's own path.
    pub media_dir: Option<PathBuf>,
}

/// Check the container after resolving the locator and checking access. Also used for a file
/// that was missing at Analyze and has returned before Import.
pub(crate) fn open_aaf_pcm(path: &Path) -> Result<(std::fs::File, bool)> {
    use std::io::{Read as _, Seek as _};
    let mut file = open_regular(path)?;
    let mut header = [0; 12];
    file.read_exact(&mut header).and_then(|()| file.rewind()).map_err(|e| EngineError::Io(format!("{}: {e}", path.display())))?;
    if header.starts_with(b"FORM") && &header[8..] == b"AIFC" {
        return Err(EngineError::Io(format!("{}: AAF import does not support AIFF-C. Convert this file to PCM AIFF or WAV.", path.display())));
    }
    Ok((file, crate::aaf::is_pcm_aiff(&header)))
}

#[cfg(not(target_arch = "wasm32"))]
impl soundcraft_interchange::aaf::MediaResolver for LocalMedia {
    fn resolve(&mut self, locator: &Path) -> std::result::Result<soundcraft_interchange::aaf::MediaInfo, soundcraft_interchange::aaf::MediaError> {
        use soundcraft_interchange::aaf::{MediaError, MediaInfo, wav_info};
        let (path, relinked_from) = match &self.media_dir {
            // The locator itself is read: one naming another computer or a device (text from the
            // AAF file) is refused from its text alone, before anything looks it up. One that only
            // reaches another computer through a link, or names another drive inside its path, isn't
            // looked up either: missing.
            None => {
                let local = local_spelling(locator);
                crate::file_access::refuse_network_and_device(&local)
                    .map_err(|_| MediaError::Invalid(format!("Locator names a file on another computer or a device: {}", locator.display())))?;
                if !may_look_up(&local) {
                    return Err(MediaError::Missing(locator.display().to_string()));
                }
                crate::file_access::check_read(&local).map_err(MediaError::Invalid)?;
                (lenient_canonical(&local), None)
            }
            // Only a file name is used, whatever computer the locator names: that of the file the
            // locator leads to when it is on this computer and may be looked up (a link beside the
            // AAF to a recording relinks by the recording's name), otherwise the locator's own.
            Some(dir) => {
                let local = local_spelling(locator);
                let target = (may_look_up(&local) && crate::file_access::check_read(&local).is_ok() && std::fs::symlink_metadata(&local).is_ok())
                    .then(|| lenient_canonical(&local))
                    .filter(|target| target.is_file());
                let name = match target.as_deref().and_then(Path::file_name) {
                    Some(name) => name,
                    None => locator_name_in(locator, dir)
                        .ok_or_else(|| MediaError::Invalid(format!("Locator has no file name: {}", locator.display())))?,
                };
                let chosen = dir.join(name);
                // A Windows device name such as `CON.wav`, a name the system can't look up or a link
                // that leads nowhere names no file in the folder: missing, like any other. Any other
                // refusal by the roots keeps its reason. Both come before links are followed below;
                // `dir` is a real path (on a mapped drive, the share). So does a file there that is a
                // link to another computer: it isn't looked up.
                if crate::file_access::names_no_file(name) || !may_look_up_in(&chosen, &[dir.as_path()]) {
                    return Err(MediaError::Missing(chosen.display().to_string()));
                }
                if let Err(why) = crate::file_access::check_read_canonical(&chosen) {
                    return Err(if crate::file_access::is_unresolvable(&why) {
                        MediaError::Missing(chosen.display().to_string())
                    } else {
                        MediaError::Invalid(why)
                    });
                }
                let resolved = lenient_canonical(&chosen);
                if resolved.parent() != Some(dir.as_path()) {
                    return Err(MediaError::Invalid(format!("Relink escapes media directory: {}", chosen.display())));
                }
                let from = (!locator_names(locator, &chosen, &resolved)).then(|| locator.display().to_string());
                (resolved, from)
            }
        };
        if !path.is_file() {
            return Err(MediaError::Missing(path.display().to_string()));
        }
        // Its real path (on a mapped drive, the share).
        crate::file_access::check_read_canonical(&path).map_err(MediaError::Invalid)?;
        let (file, aiff) = open_aaf_pcm(&path).map_err(|e| MediaError::Invalid(e.to_string()))?;
        let invalid = |why: String| MediaError::Invalid(format!("{}: {why}", path.display()));
        let (channels, frames, sample_rate) = if aiff {
            let decoder = craft_audio::Decoder::open(file, None, &Default::default()).map_err(|e| invalid(e.to_string()))?;
            let info = decoder.info();
            (info.channels, info.frames, info.sample_rate)
        } else {
            let info = wav_info(std::io::BufReader::new(file)).map_err(invalid)?;
            (info.channels, info.frames, info.sample_rate)
        };
        Ok(MediaInfo { path: path.display().to_string(), relinked_from, channels, frames, sample_rate, aiff })
    }
}

/// The last name in an AAF locator, split at both `/` and `\` on every platform: an AAF written on
/// Windows names `\\server\share\take.wav`, a relative `Audio\take.wav` or `file:///C:/me/take.wav`
/// (read as `/C:/me/take.wav`), and the backslashed ones are one name with no separator elsewhere.
/// `None` for a locator ending in no name, `.` or `..`. The name is taken as written, not read as
/// a path: on Windows `A:take.wav` would read as `take.wav` on drive `A:`, and is a name no file
/// there has ([`crate::file_access::names_no_file`]).
#[cfg(not(target_arch = "wasm32"))]
fn locator_file_name(locator: &Path) -> Option<&std::ffi::OsStr> {
    let Some(text) = locator.to_str() else { return locator.file_name() };
    let last = text.rsplit(['/', '\\']).next().unwrap_or(text);
    (!matches!(last, "" | "." | "..")).then(|| OsStr::new(last))
}

/// The name an AAF `locator` gives its file in the folder `dir`. Off Windows a backslash is an
/// ordinary character in a file name, so the locator's own last name (after its last `/`) is taken
/// when `dir` holds an entry of that name, such as `Room\Take 1.wav`; otherwise the name after its
/// last `/` or `\`, as [`locator_file_name`] gives it. Only the entry's presence is asked here: the
/// caller checks the chosen file with the roots as before.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn locator_name_in<'a>(locator: &'a Path, dir: &Path) -> Option<&'a std::ffi::OsStr> {
    let split = locator_file_name(locator)?;
    // The name after the last `/` as written: a locator ending in `.` or `..` names no file, as
    // `split` says, even where reading it as a path would drop the `.`.
    let Some(text) = locator.to_str() else { return Some(split) };
    let own = OsStr::new(text.rsplit('/').next().unwrap_or(text));
    if !cfg!(windows) && own != split && std::fs::symlink_metadata(dir.join(own)).is_ok() { Some(own) } else { Some(split) }
}

/// Whether a component of `path` after its first holds a drive, share or root of its own, such
/// as `D:remote` on Windows in `C:\missing\D:remote\take.wav`: joining it onto the components
/// before would replace them, so the path would be read as one on another drive. Never elsewhere.
#[cfg(not(target_arch = "wasm32"))]
fn has_inner_prefix(path: &Path) -> bool {
    use std::path::Component;
    path.components().skip(1).any(|c| matches!(c, Component::Normal(n) if !matches!(Path::new(n).components().next(), Some(Component::Normal(_)))))
}

/// Whether an AAF `locator` names `found`, the file taken from the media folder as `chosen`, so
/// the import isn't reported as a relink. A locator that is `chosen` or `found` as written is
/// compared as text (an AAF on a share joins its relative locators onto its `\\?\UNC\` folder).
/// Otherwise only a locator on this computer's disks that the roots allow, and none of whose links
/// leads off them, is looked up; one naming another computer, a device or a place outside the
/// roots, or reached through a link to one other than the share the media folder stands on,
/// counts as moved. Its links are judged by their own text, so deciding this never contacts a
/// share the import doesn't already read from.
#[cfg(not(target_arch = "wasm32"))]
fn locator_names(locator: &Path, chosen: &Path, found: &Path) -> bool {
    if locator == chosen || locator == found {
        return true;
    }
    let locator = local_spelling(locator);
    // A link to the share the media folder stands on contacts no computer the import doesn't
    // already read from: the AAF's own folder reached through a mapped drive, whose relative
    // locators are joined onto the folder as given (`open_aaf`).
    let folder = chosen.parent().unwrap_or(chosen);
    crate::file_access::refuse_network_and_device(&locator).is_ok()
        && !has_inner_prefix(&locator)
        && may_look_up_in(&locator, &[folder])
        && crate::file_access::check_read(&locator).is_ok()
        && lenient_canonical(&locator) == found
}

/// `locator` as a path on this computer: on Windows `file:///C:/me/a.wav` gives `/C:/me/a.wav`,
/// which stands for the drive path `C:/me/a.wav`. Any other locator as it is.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn local_spelling(locator: &Path) -> std::borrow::Cow<'_, Path> {
    let drive = locator.to_str().filter(|t| {
        let b = t.as_bytes();
        cfg!(windows) && b.len() > 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' && b[3] == b'/'
    });
    drive.map_or(std::borrow::Cow::Borrowed(locator), |text| std::borrow::Cow::Owned(PathBuf::from(&text[1..])))
}

/// Whether a path taken from a file's contents (in its [`local_spelling`]) may be looked up on
/// this computer at all: it names no other computer or device as written, no other drive inside
/// its path ([`has_inner_prefix`]), and none of its links leads off this computer's disks, judged
/// from each link's own text. Checked before anything follows the path, so a locator never makes
/// the import contact a share; one that fails is treated as missing or moved, not read.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn may_look_up(path: &Path) -> bool {
    crate::file_access::refuse_network_and_device(path).is_ok() && !has_inner_prefix(path) && crate::file_access::links_stay_on_disk(path, &[])
}

/// Whether `file`, a name taken from a file's contents joined onto `folder`, a folder the person
/// chose (`folders`: its spellings), may be looked up: none of its links leads off this computer's
/// disks, except to the share or prefix the folder itself stands on. Checked before anything
/// follows it, like [`may_look_up`]; the folder itself may well be on a share.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn may_look_up_in(file: &Path, folders: &[&Path]) -> bool {
    crate::file_access::links_stay_on_disk(file, folders)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod locator_tests {
    use super::*;

    /// A locator that is the media-folder file as written names it, with no lookup: a relative
    /// locator of an AAF on a share is joined onto its `\\?\UNC\` folder, whose prefix would
    /// otherwise count it as moved.
    #[test]
    fn a_locator_that_is_the_chosen_file_is_not_a_relink() {
        let chosen = Path::new(r"\\?\UNC\server\share\media\a.wav");
        assert!(locator_names(chosen, chosen, Path::new("/elsewhere/a.wav")));
        let found = Path::new(r"\\?\UNC\server\share\real\a.wav");
        assert!(locator_names(found, chosen, found));
        let other = Path::new(r"\\?\UNC\server\share\other\a.wav");
        assert!(!locator_names(other, chosen, found));
    }

    #[test]
    fn locator_names_split_at_both_separators() {
        assert_eq!(locator_file_name(Path::new(r"\\server\share\take.wav")), Some(std::ffi::OsStr::new("take.wav")));
        assert_eq!(locator_file_name(Path::new("/base/Audio/take.wav")), Some(std::ffi::OsStr::new("take.wav")));
        assert_eq!(locator_file_name(Path::new(r"/base/Audio\take.wav")), Some(std::ffi::OsStr::new("take.wav")));
        assert_eq!(locator_file_name(Path::new(r"/base/Audio\..")), None);
        // Not a drive prefix: the name as written.
        assert_eq!(locator_file_name(Path::new("/Audio/A:take.wav")), Some(std::ffi::OsStr::new("A:take.wav")));
    }

    /// A locator ending in `.` names no file, even where the folder holds the name before it.
    #[test]
    fn a_locator_ending_in_a_dot_names_no_file() {
        let dir = std::env::temp_dir().join(format!("sc-locator-dot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("take.wav"), b"").unwrap();
        let got = locator_name_in(Path::new("/elsewhere/take.wav/."), &dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got, None);
    }

    /// On Windows a path with another drive inside it (`D:remote`) is neither rebuilt onto that
    /// drive nor looked up: as a locator it is refused, and never names the media-folder file.
    #[cfg(windows)]
    #[test]
    fn a_locator_with_a_drive_inside_it_is_not_rebuilt_onto_that_drive() {
        use soundcraft_interchange::aaf::{MediaError, MediaResolver};
        let inner = Path::new(r"C:\sc-missing-folder\D:remote\take.wav");
        assert!(has_inner_prefix(inner) && !has_inner_prefix(Path::new(r"C:\sc-missing-folder\remote\take.wav")));
        assert_eq!(lenient_canonical(inner), inner);
        let found = Path::new(r"D:\remote\take.wav");
        assert!(!locator_names(Path::new("/C:/sc-missing-folder/D:remote/take.wav"), found, found));
        let got = LocalMedia { media_dir: None }.resolve(Path::new("/C:/sc-missing-folder/D:remote/take.wav"));
        assert!(matches!(got, Err(MediaError::Missing(_))), "{got:?}");
    }

    /// On Windows a `file:///C:/…` locator, read as `/C:/…`, names the local file on drive `C:`
    /// and is read from there.
    #[cfg(windows)]
    #[test]
    fn a_file_url_locator_with_a_drive_reads_its_local_file() {
        use soundcraft_interchange::aaf::MediaResolver;
        let dir = std::env::temp_dir().join(format!("sc-locator-drive-url-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = std::fs::canonicalize(&dir).unwrap().join("take.wav");
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 480]] };
        std::fs::write(&wav, craft_audio::encode(&audio, &EncodeOptions::default()).unwrap()).unwrap();
        let plain = wav.to_str().unwrap().trim_start_matches(r"\\?\").replace('\\', "/");
        let got = LocalMedia { media_dir: None }.resolve(Path::new(&format!("/{plain}")));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got.map(|m| m.frames).ok(), Some(480));
    }

    /// On Windows a locator reached through a folder link to another computer is missing when read
    /// directly, decided from the link's text: the share (a TEST-NET address) is never contacted.
    #[cfg(windows)]
    #[test]
    fn a_locator_through_a_link_to_a_share_is_not_read() {
        use soundcraft_interchange::aaf::{MediaError, MediaResolver};
        let dir = std::env::temp_dir().join(format!("sc-locator-share-read-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("remote");
        if let Err(e) = std::os::windows::fs::symlink_dir(r"\\203.0.113.5\s\media", &link) {
            eprintln!("skipped: cannot make a folder link: {e}");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let started = std::time::Instant::now();
        let got = LocalMedia { media_dir: None }.resolve(&link.join("a.wav"));
        let elapsed = started.elapsed();
        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(matches!(got, Err(MediaError::Missing(_))), "{got:?}");
        assert!(elapsed < std::time::Duration::from_secs(5), "looked up the share: {elapsed:?}");
    }

    /// On Windows a locator that is a link to another computer's file whose name ends in a period,
    /// which Win32 lookups trim, is missing media with a media folder too: the link is judged for
    /// where it leads before its name, so the share (a TEST-NET address) is never contacted.
    #[cfg(windows)]
    #[test]
    fn a_locator_linking_to_a_trimmed_name_on_a_share_is_not_looked_up() {
        use soundcraft_interchange::aaf::{MediaError, MediaResolver};
        let base = std::env::temp_dir().join(format!("sc-locator-share-trimmed-{}", std::process::id()));
        let media = base.join("media");
        std::fs::create_dir_all(&media).unwrap();
        let link = base.join("take.wav");
        if let Err(e) = std::os::windows::fs::symlink_file(r"\\?\UNC\203.0.113.5\s\recording.", &link) {
            eprintln!("skipped: cannot make a file link: {e}");
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        let started = std::time::Instant::now();
        let got = LocalMedia { media_dir: Some(std::fs::canonicalize(&media).unwrap()) }.resolve(&link);
        let elapsed = started.elapsed();
        let _ = std::fs::remove_file(&link);
        let _ = std::fs::remove_dir_all(&base);
        assert!(matches!(got, Err(MediaError::Missing(_))), "{got:?}");
        assert!(elapsed < std::time::Duration::from_secs(5), "looked up the share: {elapsed:?}");
    }

    /// A locator that is a link on this computer to a recording relinks by the recording's name, as
    /// on main: the media folder's file of that name is read, not one named as the link is.
    #[cfg(any(unix, windows))]
    #[test]
    fn a_locator_that_links_to_a_recording_relinks_by_its_name() {
        use soundcraft_interchange::aaf::MediaResolver;
        let base = std::env::temp_dir().join(format!("sc-locator-alias-{}", std::process::id()));
        let media = base.join("media");
        std::fs::create_dir_all(&media).unwrap();
        let wav = |frames: usize| {
            let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; frames]] };
            craft_audio::encode(&audio, &EncodeOptions::default()).unwrap()
        };
        std::fs::write(media.join("real.wav"), wav(480)).unwrap();
        let alias = base.join("alias.wav");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(media.join("real.wav"), &alias);
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(media.join("real.wav"), &alias);
        if let Err(e) = linked {
            eprintln!("skipped: cannot make a file link: {e}");
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        let real = std::fs::canonicalize(media.join("real.wav")).unwrap();
        let mut resolver = LocalMedia { media_dir: Some(std::fs::canonicalize(&media).unwrap()) };
        let only = resolver.resolve(&alias).map(|m| (m.path, m.frames));
        // An unrelated file named as the link is in the folder too.
        std::fs::write(media.join("alias.wav"), wav(96)).unwrap();
        let both = resolver.resolve(&alias).map(|m| (m.path, m.frames));
        let _ = std::fs::remove_file(&alias);
        let _ = std::fs::remove_dir_all(&base);
        for got in [only, both] {
            assert_eq!(got.ok(), Some((real.display().to_string(), 480)));
        }
    }

    /// On Windows a WAV in the media folder that is a link to another computer is missing media,
    /// decided from the link's text: the share (a TEST-NET address) is never contacted.
    #[cfg(windows)]
    #[test]
    fn a_media_folder_file_linking_to_a_share_is_missing() {
        use soundcraft_interchange::aaf::{MediaError, MediaResolver};
        let dir = std::env::temp_dir().join(format!("sc-media-file-share-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        if let Err(e) = std::os::windows::fs::symlink_file(r"\\203.0.113.5\s\take.wav", dir.join("take.wav")) {
            eprintln!("skipped: cannot make a file link: {e}");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let mut media = LocalMedia { media_dir: Some(std::fs::canonicalize(&dir).unwrap()) };
        let started = std::time::Instant::now();
        let got = media.resolve(Path::new("/elsewhere/take.wav"));
        let elapsed = started.elapsed();
        let _ = std::fs::remove_file(dir.join("take.wav"));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(matches!(got, Err(MediaError::Missing(_))), "{got:?}");
        assert!(elapsed < std::time::Duration::from_secs(5), "looked up the share: {elapsed:?}");
    }

    /// On Windows a locator whose name holds a colon is missing media, even when the media folder
    /// holds a file named as the part after the colon.
    #[cfg(windows)]
    #[test]
    fn a_locator_name_with_a_colon_is_missing_on_windows() {
        use soundcraft_interchange::aaf::{MediaError, MediaResolver};
        let dir = std::env::temp_dir().join(format!("sc-locator-colon-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("take.wav"), b"").unwrap();
        let mut media = LocalMedia { media_dir: Some(std::fs::canonicalize(&dir).unwrap()) };
        let got = media.resolve(Path::new("/Audio/A:take.wav"));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(matches!(got, Err(MediaError::Missing(_))), "{got:?}");
    }

    /// A locator reached through a folder link to another computer counts as moved, decided from
    /// the link's own text: the share (a TEST-NET address) is never contacted.
    #[cfg(windows)]
    #[test]
    fn a_locator_through_a_link_to_a_share_is_a_relink() {
        let dir = std::env::temp_dir().join(format!("sc-locator-share-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("remote");
        if let Err(e) = std::os::windows::fs::symlink_dir(r"\\203.0.113.5\s\media", &link) {
            eprintln!("skipped: cannot make a folder link: {e}");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let found = dir.join("a.wav");
        let started = std::time::Instant::now();
        let names = locator_names(&link.join("a.wav"), &found, &found);
        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!names);
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "looked up the share: {:?}", started.elapsed());
    }
}

/// `realpath` without requiring the path to exist: the longest existing prefix is canonical
/// (symlinks resolved) and the remaining components are appended after lexical `.`/`..` handling.
/// A path with another drive inside it ([`has_inner_prefix`]) is given back as it is, with nothing
/// looked up: rebuilt, it would name that drive.
#[cfg(not(target_arch = "wasm32"))]
fn lenient_canonical(path: &Path) -> PathBuf {
    use std::path::Component;
    if has_inner_prefix(path) {
        return path.to_path_buf();
    }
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
pub(crate) fn read_aaf_plan(_: &str, _: &str, _: Option<&str>, _: Option<u32>) -> Result<Value> {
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

    /// A capped read (settings, thumbnails) refuses a FIFO with no writer instead of waiting on it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_capped_read_refuses_a_pipe_instead_of_waiting() {
        let dir = scratch("capped-pipe");
        let pipe = dir.join("plugins.json");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status().is_ok_and(|s| s.success());
        // Every Linux system has `mkfifo`: there the check never goes unrun.
        assert!(made || !cfg!(target_os = "linux"), "mkfifo failed");
        if made {
            // On a worker, so a read that waits for a writer fails the test instead of hanging the suite.
            let (tx, rx) = std::sync::mpsc::channel();
            let at = pipe.clone();
            std::thread::spawn(move || {
                let _ = tx.send(read_file_capped(&at, 64).map_err(|e| e.to_string()));
            });
            let read = rx.recv_timeout(std::time::Duration::from_secs(10)).expect("the read waited on the pipe");
            let err = read.unwrap_err();
            assert!(err.contains("not a regular file"), "{err}");
        }
        std::fs::write(dir.join("ok.json"), b"{}").unwrap();
        assert_eq!(read_file_capped(dir.join("ok.json"), 64).unwrap(), b"{}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The app asks for a movie's stamp on its UI thread before it places the movie. A pipe with no writer put in
    /// the movie's place is not waited on: it has no stamp, so what was read from the movie is not placed.
    #[cfg(unix)]
    #[test]
    fn a_pipe_in_a_movies_place_has_no_stamp_and_is_not_waited_on() {
        let dir = scratch("movie-pipe");
        let movie = dir.join("movie.mp4");
        std::fs::write(&movie, b"a movie").unwrap();
        assert!(movie_stamp(&movie).is_some());
        std::fs::remove_file(&movie).unwrap();
        let made = std::process::Command::new("mkfifo").arg(&movie).status().is_ok_and(|s| s.success());
        assert!(made || !cfg!(target_os = "linux"), "mkfifo failed");
        if made {
            // On a worker, so an open that waits for a writer fails the test instead of hanging the suite.
            let (tx, rx) = std::sync::mpsc::channel();
            let at = movie.clone();
            std::thread::spawn(move || {
                let _ = tx.send(movie_stamp(&at));
            });
            let stamp = rx.recv_timeout(std::time::Duration::from_secs(10)).expect("the stamp waited on the pipe");
            assert!(stamp.is_none());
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
        assert_eq!(export_clips(&e, &[c.id], &dir.to_string_lossy(), &EncodeOptions::default()).unwrap().0, 1);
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
        let n = crate::file_access::confine(Some(&roots), || export_clips(&e, &[c.id], &dir.to_string_lossy(), &EncodeOptions::default())).unwrap().0;
        assert_eq!(n, 1);
        assert!(!target.exists(), "the export followed the link out of the root");
        assert!(dir.join(format!("{}-2.wav", sanitize_name(&c.name))).is_file(), "the next free name was used");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&elsewhere);
    }
}

#[cfg(test)]
mod stem_tests {
    use super::*;
    use soundcraft_model::{Route, Track};

    /// Stems have the session's name in front, so tracks AUX and _AUX keep names that differ.
    #[test]
    fn stems_of_tracks_aux_and_underscore_aux_are_two_files() {
        let dir = std::env::temp_dir().join(format!("soundcraft-aux-stems-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = crate::Engine::default();
        for name in ["AUX", "_AUX"] {
            e.execute("track.new", &serde_json::json!({"kind": "audio", "name": name})).unwrap();
        }
        let r = e.execute("file.bounce_stems", &serde_json::json!({"dir": dir.to_string_lossy(), "start": 0, "end": 480})).unwrap();
        let files = std::fs::read_dir(&dir).unwrap().count();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(files, 2, "{r}");
    }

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

    /// A stem makes the plugins it plays and no others, and is the same sample for sample as with all of them made:
    /// here the slowest track and the slowest aux of the song are ones it leaves out.
    #[test]
    fn a_stem_makes_only_the_plugins_it_plays_and_sounds_the_same() {
        let mut e = crate::Engine::default();
        let s = e.session_mut();
        let sr = s.sample_rate.hz();
        let noise: Vec<f32> = (0..sr / 2).map(|i| ((i * 7919) % 1000) as f32 / 2000.0 - 0.25).collect();
        let source = add_source(s, "noise", AudioBuffer { sample_rate: sr, channels: vec![noise.clone(), noise] }, None, FileFormat::Wav);
        let [verb, other, group] = ["Verb", "Other", "Group"].map(|n| s.add_bus(n, ChannelFormat::Stereo));
        let track = |s: &mut Session, kind, name: &str, plugin: &str, change: &dyn Fn(&mut Track)| {
            let id = s.add_track(kind, ChannelFormat::Stereo, Some(name));
            if kind == TrackKind::Audio {
                let clip = Clip::audio(s.new_clip_id(), name, source, 0, 0, i64::from(sr / 2));
                crate::edit::place_clip(s, id, clip);
            }
            let t = s.track_mut(id).unwrap();
            t.mixer.inserts[0] = Some(soundcraft_model::Insert::new(plugin));
            change(t);
            id
        };
        let send = |t: &mut Track, bus, pre| {
            let mut slot = soundcraft_model::SendSlot::new(Route::Bus(bus));
            (slot.level_db, slot.pre_fader) = (0.0, pre);
            t.mixer.sends[0] = Some(slot);
        };
        let lead = track(s, TrackKind::Audio, "Lead", "gain", &|t| send(t, verb, false));
        track(s, TrackKind::Audio, "Slow", "pitch_shifter", &|t| {
            send(t, verb, true);
            t.mixer.output = Route::Bus(other);
        });
        track(s, TrackKind::Audio, "Grouped", "gain", &|t| t.mixer.output = Route::Bus(group));
        let aux = |input| move |t: &mut Track| t.mixer.input = Route::Bus(input);
        track(s, TrackKind::Aux, "Chorus", "chorus", &aux(verb));
        track(s, TrackKind::Aux, "Other", "pitch_shifter", &|t| {
            aux(other)(t);
            t.mixer.output = Route::Bus(group);
        });
        track(s, TrackKind::Aux, "Group", "chorus", &|t| {
            aux(group)(t);
            let mut lane = soundcraft_model::AutomationLane::new(soundcraft_model::AutoParam::Volume);
            lane.set_point(0, -40.0);
            lane.set_point(i64::from(sr / 2), 0.0);
            t.automation.push(lane);
        });
        track(s, TrackKind::Master, "Mix", "gain", &|_| {});

        let s = e.session();
        let plugins = |s: &Session| -> Vec<String> {
            s.tracks.iter().filter(|t| t.mixer.inserts.iter().any(Option::is_some)).map(|t| t.name.clone()).collect()
        };
        assert_eq!(plugins(&stem_session(s, lead, Range::new(0, 48_000))), ["Lead", "Chorus", "Mix"]);

        let dir = std::env::temp_dir().join(format!("soundcraft-stems-heard-{}", std::process::id()));
        let (r, opts) = (Range::new(4_800, 20_000), EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Float32));
        let files = bounce_stems(&e, &dir.to_string_lossy(), r, &opts).unwrap();
        assert_eq!(files.len(), 3);
        for (id, file) in e.session().tracks.iter().filter(|t| t.kind == TrackKind::Audio).map(|t| t.id).zip(files) {
            let mut all = e.session().clone();
            let behind = soundcraft_mix::returns_behind(&all, id, r);
            for t in &mut all.tracks {
                t.mixer.solo = t.id == id;
                t.mixer.solo_safe = behind.contains(&t.id);
                if t.kind == TrackKind::Audio && t.id != id {
                    t.mixer.sends[0] = None;
                }
            }
            let whole = soundcraft_mix::render_range(&all, r, 1024);
            let (_, stem) = craft_audio::decode(&std::fs::read(&file).unwrap(), None).unwrap();
            assert!(stem.peak() > 0.01);
            assert!(stem.channels == whole, "{file} changed");
        }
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
    #[test]
    fn replace_file_refuses_a_readonly_target_and_keeps_its_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = readonly_file(dir.path(), "readonly.scraft");
        let tmp = dir.path().join("readonly.scraft.tmp");
        let result = replace_file(&tmp, &path, b"new");
        let left_over = tmp.exists();
        let bytes = std::fs::read(&path).unwrap();
        assert!(result.is_err());
        assert_eq!(bytes, b"old contents");
        assert!(!left_over, "the temporary file is removed");
    }
    /// A read-only `name` in `dir` holding `old contents`.
    fn readonly_file(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, b"old contents").unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions).unwrap();
        path
    }
    #[test]
    fn save_as_cannot_reach_a_live_checkpoint_through_a_missing_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Autosave");
        let writer = crate::autosave::Autosaver::new(root.clone());
        writer.write(Engine::default().session_arc(), None, None);
        writer.flush().unwrap();
        let active = std::fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        let checkpoint = active.join("version-0000000000000001/session.scraft");
        let before = std::fs::read(&checkpoint).unwrap();
        let missing = root.join("missing");
        let hidden = missing.join("..").join(checkpoint.strip_prefix(&root).unwrap());
        let mut e = Engine::default();
        e.session_mut().name = "Different project".into();
        assert!(e.execute("session.save_as", &serde_json::json!({"path": hidden, "replace": true})).is_err());
        assert!(!missing.exists());
        assert_eq!(std::fs::read(checkpoint).unwrap(), before);
        assert!(e.path.is_none());

        // A parent reached through an existing directory is unambiguous,
        // even when the new project's own folders do not exist yet.
        let outside = root.join("../Projects/New/Song.scraft");
        e.execute("session.save_as", &serde_json::json!({"path": outside})).unwrap();
        assert!(dir.path().join("Projects/New/Song.scraft").is_file());
    }

    /// Saving over a read-only session is refused before a backup of it is rotated or audio is written.
    #[test]
    fn saving_over_a_readonly_session_changes_nothing_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = readonly_file(dir.path(), "readonly.scraft");
        let mut e = crate::Engine::default();
        let refused = save_session_copy(&mut e, path.to_str().unwrap());
        assert!(refused.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"old contents");
        assert!(!dir.path().join("Backups").exists(), "a backup was made for a save that was refused");
    }
    /// A bounce allowed to replace its target refuses a read-only one: at its start, and again when the file
    /// became read-only while the bounce ran.
    #[test]
    fn a_bounce_refuses_to_replace_a_readonly_file() {
        let dir = tempfile::tempdir().unwrap();
        let e = crate::Engine::default();
        let bounce = |path: &Path| Bounce::new(e.session_arc(), path, Range::new(0, 1024), &EncodeOptions::default(), None, false, false);
        let path = readonly_file(dir.path(), "Before.wav");
        assert!(bounce(&path).is_err(), "refused before anything is rendered");
        assert_eq!(std::fs::read(&path).unwrap(), b"old contents");
        let started = bounce(&dir.path().join("During.wav")).unwrap().with_replace(true);
        let path = readonly_file(dir.path(), "During.wav");
        assert!(started.run().is_err(), "refused when the file is put in place");
        assert_eq!(std::fs::read(&path).unwrap(), b"old contents");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2, "no temporary file is left");
    }
    /// A write that fails part-way leaves the old file whole and nothing beside it; one that
    /// succeeds leaves the new bytes, again with nothing beside them (#2144).
    #[test]
    fn a_failed_export_leaves_the_old_file_as_it_was() {
        use std::io::Write as _;
        let dir = scratch("failed-write");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"long old contents").unwrap();
        let found = std::fs::metadata(&path).unwrap();
        let result = replace_resolved(&path, Some(&found), b"half of the new", false, |file, bytes| {
            file.write_all(&bytes[..bytes.len() / 2])?;
            Err(std::io::ErrorKind::StorageFull.into())
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"long old contents");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file is left");
        write_file(path.to_str().unwrap(), b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// A file that already has the name the new file would be written under is not this
    /// export's: it is left as it is, and the export goes through another name.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn an_export_does_not_touch_a_file_that_has_its_temporary_name() {
        let dir = scratch("temp-taken");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"old").unwrap();
        let taken = temp_names(&path).next().unwrap();
        std::fs::write(&taken, b"someone else's").unwrap();
        write_file(path.to_str().unwrap(), b"new").unwrap();
        assert_eq!(std::fs::read(&taken).unwrap(), b"someone else's");
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "nothing else is left");
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// The old file is whole while the new one is written, and stays so when the app stops in the
    /// middle (here: a panic, after which nothing is cleaned up). The next export goes through
    /// beside what that one left.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn an_export_that_stops_halfway_leaves_the_old_file_whole() {
        use std::io::Write as _;
        let dir = scratch("stopped");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"long old contents").unwrap();
        let found = std::fs::metadata(&path).unwrap();
        let stopped = std::panic::catch_unwind(|| {
            replace_resolved(&path, Some(&found), b"half of the new", false, |file, bytes| {
                file.write_all(&bytes[..bytes.len() / 2])?;
                panic!("the app quit during the export")
            })
        });
        assert!(stopped.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"long old contents");
        write_file(path.to_str().unwrap(), b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| *p != path).collect();
        assert!(matches!(&left[..], [part] if part.extension().is_some_and(|e| e == "part")), "{left:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// A name typed with other capitals, or with its accents spelled the other way, is the file that is there to a
    /// disk that takes both for one: that file is replaced, and no second one appears.
    #[test]
    fn an_export_under_another_spelling_of_the_name_replaces_the_one_file() {
        let dir = scratch("spelling");
        for (there, typed) in [("Kick.mid", "KICK.MID"), ("To\u{308}ne.mid", "T\u{f6}ne.mid")] {
            std::fs::write(dir.join(there), b"old").unwrap();
            if dir.join(typed).exists() {
                write_file(dir.join(typed).to_str().unwrap(), b"new").unwrap();
                assert_eq!(std::fs::read(dir.join(there)).unwrap(), b"new");
                assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
            }
            std::fs::remove_file(dir.join(there)).unwrap();
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// A name near the longest a file system takes leaves no room for the temporary file's ending,
    /// in bytes: a new file and a replaced one are both written, through a shorter name.
    #[test]
    fn an_export_with_a_name_near_the_longest_allowed_is_written() {
        let dir = scratch("long-name");
        for stem in ["a".repeat(246), "音".repeat(82)] {
            let path = dir.join(format!("{stem}.mid"));
            // A file system here that takes shorter names than most has no such file to export to.
            if std::fs::write(&path, b"probe").and_then(|()| std::fs::remove_file(&path)).is_err() {
                continue;
            }
            write_file(path.to_str().unwrap(), b"first").unwrap();
            write_file(path.to_str().unwrap(), b"second").unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"second");
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file is left");
            std::fs::remove_file(&path).unwrap();
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// A file with a long name can carry attributes on a disk where macOS keeps them in a second file, "._" and the
    /// name: the file that is to take them on has a name that leaves as much room.
    #[test]
    fn the_temporary_name_of_a_long_one_leaves_room_for_the_attributes_file() {
        for name in ["a".repeat(241), "a".repeat(253), "音".repeat(84)] {
            for temp in temp_names(Path::new(&name)) {
                assert!("._".len() + temp.as_os_str().len() <= 255, "{temp:?}");
            }
        }
    }
    /// A file whose name is what another's is cut short to is told apart from it: saving it leaves
    /// the copy an interrupted save of the other one kept, so that one can still be put back.
    #[cfg(unix)]
    #[test]
    fn a_name_like_a_shortened_one_does_not_take_the_other_files_copy() {
        use std::os::unix::fs::MetadataExt as _;
        // In capitals it is still the same name to a disk that ignores case.
        for (scratch_name, capitals) in [("shortened-name", false), ("shortened-name-capitals", true)] {
            let dir = scratch(scratch_name);
            let long = dir.join(format!("{}.mid", "a".repeat(246)));
            if std::fs::write(&long, b"cut sh").is_err() {
                let _ = std::fs::remove_dir_all(dir);
                return;
            }
            let kept = saving_backup(&long);
            let shortened = kept.file_name().unwrap().to_str().unwrap().strip_suffix(".old-while-saving").unwrap();
            let other = dir.join(if capitals { shortened.to_uppercase() } else { shortened.to_string() });
            let m = std::fs::metadata(&long).unwrap();
            std::fs::write(&kept, encode_saving_copy(m.dev(), m.ino(), b"the old contents", b"cut short")).unwrap();
            std::fs::write(&other, b"other").unwrap();
            write_in_place(&other, b"other, saved", std::io::Write::write_all).unwrap();
            assert_eq!(std::fs::read(&other).unwrap(), b"other, saved");
            recover_interrupted_save(&long).unwrap();
            assert_eq!(std::fs::read(&long).unwrap(), b"the old contents");
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
    /// A name that ends as a shortened one does, in capitals or not, is one file to a disk that
    /// ignores case: a copy kept under one spelling is found under the other. Where case counts,
    /// the two names stay apart.
    #[test]
    fn the_copy_of_a_name_like_a_shortened_one_is_found_by_its_other_spelling() {
        let beside = |name: &str| name_beside(render::LONGEST_NAME, Path::new(name), ".old-while-saving").to_str().unwrap().to_string();
        let (small, capitals) = (beside("vöx~0123456789abcdef"), beside("VÖX~0123456789ABCDEF"));
        assert_eq!(small.to_lowercase(), capitals.to_lowercase());
        assert_ne!(small, capitals);
        assert_ne!(beside("vox~0123456789abcdef").to_lowercase(), beside("vox~0123456789abcdee").to_lowercase());
    }
    /// Names that the part in front of the number can't tell apart (a tail cut off, or bytes that
    /// are no text) get numbers from their exact bytes, so two files never share a copy's name.
    #[test]
    fn names_the_cut_or_the_text_cannot_tell_apart_get_their_own_copy_names() {
        let beside = |name: &OsStr| name_beside(render::LONGEST_NAME, Path::new(name), ".old-while-saving");
        let cut = |tail: &str| beside(OsStr::new(&format!("{}~{tail}", "a".repeat(220))));
        assert_ne!(cut("0123456789abcdef"), cut("0123456789ABCDEF"));
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt as _;
            let bad = |byte: u8| {
                beside(OsStr::from_bytes(&[
                    b'a', byte, b'~', b'0', b'1', b'2', b'3', b'4', b'5', b'6', b'7', b'8', b'9', b'a', b'b', b'c', b'd', b'e', b'f',
                ]))
            };
            assert_ne!(bad(0xff), bad(0xfe));
        }
    }
    /// An import reads the group an export was stopped over, not the cut file.
    #[cfg(unix)]
    #[test]
    fn a_clip_group_cut_short_by_an_interrupted_export_imports_as_it_was() {
        use std::os::unix::fs::MetadataExt as _;
        let dir = scratch("interrupted-clip-group");
        let path = dir.join("drums.scgrp");
        let mut e = crate::demo::demo_engine();
        let clip = e.session().tracks.iter().flat_map(|t| t.clips()).next().unwrap().id.0;
        e.execute("file.export_clip_groups", &serde_json::json!({"path": path, "clips": [clip]})).unwrap();
        let old = std::fs::read(&path).unwrap();
        std::fs::write(&path, "{").unwrap();
        let m = std::fs::metadata(&path).unwrap();
        std::fs::write(saving_backup(&path), encode_saving_copy(m.dev(), m.ino(), &old, b"{ a new group")).unwrap();
        // Private, as a save keeps it.
        std::fs::set_permissions(saving_backup(&path), std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
        e.execute("file.import_clip_groups", &serde_json::json!({"path": path})).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), old, "the old group is whole again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A whole group written over the cut one since then is imported as it is.
    #[cfg(unix)]
    #[test]
    fn a_whole_clip_group_with_an_interrupted_exports_copy_beside_it_stays_as_it_is() {
        use std::os::unix::fs::MetadataExt as _;
        let dir = scratch("newer-clip-group");
        let path = dir.join("drums.scgrp");
        let mut e = crate::demo::demo_engine();
        let clip = e.session().tracks.iter().flat_map(|t| t.clips()).next().unwrap().id.0;
        e.execute("file.export_clip_groups", &serde_json::json!({"path": path, "clips": [clip]})).unwrap();
        let newer = std::fs::read(&path).unwrap();
        let m = std::fs::metadata(&path).unwrap();
        std::fs::write(saving_backup(&path), encode_saving_copy(m.dev(), m.ino(), b"{ the old group", b"{ a new group")).unwrap();
        let imported = e.execute("file.import_clip_groups", &serde_json::json!({"path": path}));
        assert_eq!(std::fs::read(&path).unwrap(), newer, "the import leaves a whole group alone");
        imported.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What was written into the file since the save stopped is not that save's, and stays.
    #[cfg(unix)]
    #[test]
    fn what_was_written_since_an_interrupted_save_is_not_replaced() {
        use std::os::unix::fs::MetadataExt as _;
        let dir = scratch("written-since");
        let path = dir.join("look.json");
        let (old, new) = (b"{ the old theme }", b"{ a new theme }");
        for (now, after) in [(&b"{ a newer theme"[..], &b"{ a newer theme"[..]), (b"{ a new", old), (b"{ a \0\0\0", old), (b"", old)] {
            std::fs::write(&path, now).unwrap();
            let m = std::fs::metadata(&path).unwrap();
            std::fs::write(saving_backup(&path), encode_saving_copy(m.dev(), m.ino(), old, new)).unwrap();
            recover_interrupted_save(&path).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), after);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The same on the disk: an interrupted save is put back when the file is opened by its other
    /// spelling. Skipped where the scratch folder's disk tells the two apart.
    #[cfg(unix)]
    #[test]
    fn an_interrupted_save_is_put_back_by_the_files_other_spelling() {
        use std::os::unix::fs::MetadataExt as _;
        let dir = scratch("other-spelling");
        let (saved, opened) = (dir.join("Vox~0123456789abcdef"), dir.join("vox~0123456789abcdef"));
        std::fs::write(&saved, b"cut sh").unwrap();
        if opened.exists() {
            let m = std::fs::metadata(&saved).unwrap();
            std::fs::write(saving_backup(&saved), encode_saving_copy(m.dev(), m.ino(), b"the old contents", b"cut short")).unwrap();
            recover_interrupted_save(&opened).unwrap();
            assert_eq!(std::fs::read(&saved).unwrap(), b"the old contents");
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "the copy is gone");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// The copy an interrupted save keeps can be damaged itself. One that is cut short, or whose first lines no
    /// longer say what it holds, is never written over the preset, and it stays, since it may be all there is.
    #[cfg(unix)]
    #[test]
    fn a_damaged_copy_of_an_interrupted_save_is_never_put_back() {
        use std::os::unix::fs::MetadataExt as _;
        let dir = scratch("damaged-copy");
        let file = dir.join("Vox.json");
        std::fs::write(&file, b"cut sh").unwrap();
        let m = std::fs::metadata(&file).unwrap();
        let copy = encode_saving_copy(m.dev(), m.ino(), b"the old contents", b"cut short");
        let header = copy.len() - b"the old contents".len() - b"cut short".len();
        let mut damaged: Vec<Vec<u8>> = (0..copy.len()).map(|end| copy[..end].to_vec()).collect();
        damaged.push([copy.as_slice(), b"!"].concat());
        for lengths in ["", "16", "16 9 1", "-16 9", "17 9", "18446744073709551615 9", "18446744073709551616 9", "18446744073709551615 26"] {
            let head = format!("{} {} {lengths}\n", m.dev(), m.ino());
            damaged.push([SAVING_COPY_MAGIC, head.as_bytes(), &copy[header..]].concat());
        }
        for copy in damaged {
            std::fs::write(saving_backup(&file), &copy).unwrap();
            assert!(recover_interrupted_save(&file).is_err(), "{:?}", String::from_utf8_lossy(&copy));
            assert_eq!(std::fs::read(&file).unwrap(), b"cut sh");
            assert_eq!(std::fs::read(saving_backup(&file)).unwrap(), copy, "the copy stays");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// Access taken away from the file while its export is being written is not given back by
    /// the new file, which was made with the mode the old one had: nothing is replaced. (Where a
    /// file is written in place it stays the same file, and there is nothing to undo.)
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn an_export_does_not_undo_a_mode_changed_while_it_was_written() {
        let dir = scratch("mode-changed");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let found = std::fs::metadata(&path).unwrap();
        let result = replace_resolved(&path, Some(&found), b"new", false, |file, bytes| {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            std::io::Write::write_all(file, bytes)
        });
        assert!(result.is_err_and(|e| e.to_string().contains("changed while the new one was being written")));
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file is left");
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// The same for one person's entry on the file's access list, which can lose its permissions
    /// with the mode staying as it was. Skipped where the scratch folder's file system keeps no
    /// access-control lists.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_export_does_not_undo_an_access_list_changed_while_it_was_written() {
        const LIST: &str = "system.posix_acl_access";
        let dir = scratch("acl-changed");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"old").unwrap();
        // Version 2, then (tag, permissions, id): the owner, user 65534, the owning group, the
        // mask and everyone else.
        let list = |theirs: u16| {
            let mut acl = 2u32.to_le_bytes().to_vec();
            for (tag, perm, id) in [(1u16, 6u16, u32::MAX), (2, theirs, 65_534), (4, 4, u32::MAX), (0x10, 6, u32::MAX), (0x20, 0, u32::MAX)] {
                acl.extend_from_slice(&tag.to_le_bytes());
                acl.extend_from_slice(&perm.to_le_bytes());
                acl.extend_from_slice(&id.to_le_bytes());
            }
            acl
        };
        if rustix::fs::setxattr(&path, LIST, &list(6), rustix::fs::XattrFlags::empty()).is_err() {
            eprintln!("no access-control lists here; skipping");
            let _ = std::fs::remove_dir_all(dir);
            return;
        }
        let found = std::fs::metadata(&path).unwrap();
        let result = replace_resolved(&path, Some(&found), b"new", false, |file, bytes| {
            rustix::fs::setxattr(&path, LIST, &list(0), rustix::fs::XattrFlags::empty())?;
            std::io::Write::write_all(file, bytes)
        });
        assert!(result.is_err_and(|e| e.to_string().contains("changed while the new one was being written")));
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions(), found.permissions(), "the mode alone does not show the change");
        let mut now = [0u8; 256];
        let len = rustix::fs::getxattr(&path, LIST, &mut now[..]).unwrap();
        assert_eq!(now[..len], list(0));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file is left");
        // The new file gets the list the old one had when it was opened, which is the one compared
        // before the swap, and not the one it has at the moment of copying.
        let held = Held::open(&path).unwrap();
        rustix::fs::setxattr(&path, LIST, &list(6), rustix::fs::XattrFlags::empty()).unwrap();
        let new = std::fs::File::create(dir.join("new.mid")).unwrap();
        keep_permissions(&new, &path, Some(&held)).unwrap();
        let len = rustix::fs::fgetxattr(&new, LIST, &mut now[..]).unwrap();
        assert_eq!(now[..len], list(0));
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// Access taken away after the caller looked at the file and before the export opened it is
    /// not given back either: the new file takes the mode the old one has when it is opened.
    #[cfg(unix)]
    #[test]
    fn an_export_does_not_undo_a_mode_changed_before_it_started() {
        let dir = scratch("mode-changed-before");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let found = std::fs::metadata(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        replace_resolved(&path, Some(&found), b"new", false, std::io::Write::write_all).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// A file replaced by another while its export is being written is not replaced again: the
    /// export was for the file found at the start.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn an_export_does_not_replace_a_file_put_there_while_it_was_written() {
        let dir = scratch("file-changed");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"old").unwrap();
        let found = std::fs::metadata(&path).unwrap();
        let result = replace_resolved(&path, Some(&found), b"new", false, |file, bytes| {
            // Another program saves the file its own way: a new file renamed over it.
            let theirs = dir.join("theirs");
            std::fs::write(&theirs, b"someone else's")?;
            std::fs::rename(&theirs, &path)?;
            std::io::Write::write_all(file, bytes)
        });
        assert!(result.is_err_and(|e| e.to_string().contains("changed while the new one was being written")));
        assert_eq!(std::fs::read(&path).unwrap(), b"someone else's");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file is left");
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// A new export does not replace a file that got its name while it was being written.
    #[test]
    fn a_new_export_does_not_replace_a_file_put_there_while_it_was_written() {
        let dir = scratch("name-taken");
        let path = dir.join("new.mid");
        let result = replace_resolved(&path, None, b"new", false, |file, bytes| {
            std::fs::write(&path, b"someone else's")?;
            std::io::Write::write_all(file, bytes)
        });
        assert!(result.is_err_and(|e| e.to_string().contains("another file took this name")));
        assert_eq!(std::fs::read(&path).unwrap(), b"someone else's");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file is left");
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// An export that must create a new file refuses an existing one and keeps it as it is.
    #[test]
    fn a_new_file_export_writes_only_a_free_name() {
        let dir = scratch("new-export");
        let path = dir.join("new.wav");
        let path_str = path.to_str().unwrap();
        write_file_new(path_str, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        #[cfg(unix)]
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0, "a new export is private");
        let refused = write_file_new(path_str, b"newer");
        assert!(refused.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file is left");
        let _ = std::fs::remove_dir_all(&dir);
    }
    /// A file that takes the name while a new export is staged is not replaced when it is published.
    #[test]
    fn a_new_file_export_does_not_replace_a_file_put_there_while_it_was_written() {
        let dir = scratch("new-export-taken");
        let path = dir.join("new.wav");
        let result = write_new_resolved(&path, b"new", |file, bytes| {
            std::fs::write(&path, b"someone else's")?;
            std::io::Write::write_all(file, bytes)
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"someone else's");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file is left");
        let _ = std::fs::remove_dir_all(&dir);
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
    /// Windows: a file this user is denied writing is not replaced just because the folder lets
    /// them make and rename files in it. The export is refused and the file keeps its bytes.
    #[cfg(windows)]
    #[test]
    fn export_refuses_a_file_the_user_is_denied_writing() {
        let dir = scratch("write-denied");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"old contents").unwrap();
        // The account is named by its SID, which is ASCII. `whoami` writes the account name in the
        // console's code page, so reading it as UTF-8 garbles a name with non-ASCII letters.
        let out = std::process::Command::new("whoami").args(["/user", "/fo", "csv", "/nh"]).output().unwrap();
        let line = String::from_utf8_lossy(&out.stdout);
        let sid = line.trim().rsplit(',').next().unwrap_or_default().trim_matches('"');
        assert!(sid.starts_with("S-1-"), "whoami gave no SID: {line}");
        let user = format!("*{sid}");
        let icacls = |args: &[&str]| std::process::Command::new("icacls").arg(&path).args(args).output().is_ok_and(|out| out.status.success());
        assert!(icacls(&["/deny", &format!("{user}:(WD,AD)")]), "icacls could not deny {user}");
        let refused = std::fs::OpenOptions::new().write(true).open(&path).is_err();
        let result = write_file(path.to_str().unwrap(), b"new");
        let bytes = std::fs::read(&path).unwrap();
        icacls(&["/remove:d", &user]);
        assert!(refused, "the deny entry did not take");
        assert!(result.is_err());
        assert_eq!(bytes, b"old contents");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file is left");
        let _ = std::fs::remove_dir_all(dir);
    }
    /// Windows: the file an export is written through has the folder's access list, which may let in
    /// people the old file's doesn't. Nobody opens it while it is written.
    #[cfg(windows)]
    #[test]
    fn the_file_an_export_is_written_through_is_not_open_to_others() {
        let dir = scratch("not-shared");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"old").unwrap();
        let found = std::fs::metadata(&path).unwrap();
        let through = temp_names(&path).next().unwrap();
        replace_resolved(&path, Some(&found), b"new", false, |file, bytes| {
            std::io::Write::write_all(file, bytes)?;
            assert!(through.exists() && std::fs::File::open(&through).is_err(), "the new file can be read while it is written");
            Ok(())
        })
        .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        std::fs::remove_dir_all(dir).unwrap();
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
    /// A folder that takes no new file (here: read-only) can't hold the file an export is written
    /// through, or the copy kept while a file is written in place. The export is refused and the
    /// old file stays, rather than being cut short and written where it is.
    #[cfg(unix)]
    #[test]
    fn export_into_a_folder_that_takes_no_new_file_is_refused() {
        let dir = scratch("readonly-folder");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"old").unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let result = write_file(path.to_str().unwrap(), b"new");
        // Root is not held back by the folder's mode: there the export goes through.
        let takes_new_files = std::fs::File::create(dir.join("probe")).is_ok();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        if !takes_new_files {
            assert!(result.is_err());
            assert_eq!(std::fs::read(&path).unwrap(), b"old");
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing is left beside it");
        }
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
    /// macOS: an access-control entry of the old file is on the one that takes its place.
    #[cfg(target_os = "macos")]
    #[test]
    fn export_replacement_keeps_the_macos_access_control_list() {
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
        write_file(path.to_str().unwrap(), b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert!(listed(&path).contains("everyone allow read"), "{}", listed(&path));
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// Runs a macOS tool on `path`; false when it fails.
    #[cfg(target_os = "macos")]
    fn tool(line: &[&str], path: &Path) -> bool {
        std::process::Command::new(line[0]).args(&line[1..]).arg(path).status().is_ok_and(|s| s.success())
    }
    /// The extended attributes of `path` and the entries of its access list, a line each.
    #[cfg(target_os = "macos")]
    fn carried(path: &Path) -> Vec<String> {
        let lines = |line: &[&str]| {
            let out = std::process::Command::new(line[0]).args(&line[1..]).arg(path).output().unwrap();
            String::from_utf8_lossy(&out.stdout).lines().map(str::to_string).collect::<Vec<_>>()
        };
        lines(&["xattr", "-l"]).into_iter().chain(lines(&["ls", "-lde"]).into_iter().skip(1)).collect()
    }
    /// macOS: the new file has the old one's access list, attributes (a tag, the quarantine mark), flags and creation
    /// date before a byte is written to it, and starts empty: none of the old bytes are ever in it, not even those of
    /// a file the system keeps compressed.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_new_file_has_all_the_old_one_carries_but_its_bytes() {
        use std::io::{Seek as _, Write as _};
        use std::os::macos::fs::{FileTimesExt as _, MetadataExt as _};
        use std::os::unix::fs::MetadataExt as _;
        let dir = scratch("macos-carried");
        let (plain, packed) = (dir.join("plain.txt"), dir.join("packed.txt"));
        std::fs::write(&plain, "old contents ".repeat(20_000)).unwrap();
        assert!(tool(&["ditto", "--hfsCompression", plain.to_str().unwrap()], &packed));
        for path in [&plain, &packed] {
            for line in [
                &["chmod", "+a", "everyone deny execute"][..],
                &["chmod", "+a", "_www allow read"],
                &["xattr", "-w", "com.apple.metadata:_kMDItemUserTags", "a tag"],
                &["xattr", "-w", "com.apple.quarantine", "0081;5f000000;Test;"],
                &["chflags", "hidden"],
            ] {
                assert!(tool(line, path), "{line:?}");
            }
            let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
            std::fs::File::open(path).unwrap().set_times(std::fs::FileTimes::new().set_created(long_ago).set_modified(long_ago)).unwrap();
            let (before, found) = (carried(path), std::fs::metadata(path).unwrap());
            assert!(before.len() >= 4, "{before:?}");
            // It stays private until the caller gives it the mode, when it has the whole list.
            let (tmp, part) = new_beside(path).unwrap();
            take_on(&part, path, &found).unwrap();
            assert_eq!((part.metadata().unwrap().mode() & 0o777, part.metadata().unwrap().len()), (0o600, 0));
            assert!(part.metadata().unwrap().modified().unwrap() > found.modified().unwrap(), "it changes now, also if nothing is written to it");
            assert_eq!(carried(&tmp), before);
            std::fs::remove_file(&tmp).unwrap();
            replace_resolved(path, Some(&found), b"new", false, |file, bytes| {
                assert_eq!((file.metadata()?.len(), file.stream_position()?), (0, 0));
                assert_eq!(carried(&temp_names(path).next().unwrap()), before);
                file.write_all(bytes)
            })
            .unwrap();
            let now = std::fs::metadata(path).unwrap();
            assert_eq!(std::fs::read(path).unwrap(), b"new");
            assert_eq!(carried(path), before);
            assert_ne!(now.st_ino(), found.st_ino(), "it is a new file");
            // Compressed is what its bytes were (`UF_COMPRESSED`), not what it is.
            assert_eq!(now.st_flags(), found.st_flags() & !0x20);
            assert_eq!(now.created().unwrap(), long_ago);
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "no temporary file is left");
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// macOS: an old file of a group this user isn't in. In a folder of that group the new file starts with it and keeps
    /// it. In a folder of another group it can't have it: if the old group may do more than everyone else, the export is
    /// refused, also when asked beforehand, and the old file stays. If not, the new file has the folder's group, the old
    /// mode and all else the old file carries.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_file_of_another_group_is_replaced_only_if_that_group_has_no_more_access() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let dir = scratch("macos-other-group");
        // What is made in a folder has its group, and few users are in that of /tmp. Moving a file keeps its group.
        let shared = Path::new("/tmp").join(format!("sc-other-group-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&shared);
        std::fs::create_dir(&shared).unwrap();
        let (made, probe) = (shared.join("made"), dir.join("probe"));
        std::fs::write(&probe, b"").unwrap();
        let theirs = std::fs::metadata(&shared).unwrap().gid();
        if std::fs::metadata(&probe).unwrap().gid() == theirs || std::os::unix::fs::chown(&probe, None, Some(theirs)).is_ok() {
            eprintln!("this user is in the group of /tmp; skipping");
            let _ = (std::fs::remove_dir_all(shared), std::fs::remove_dir_all(dir));
            return;
        }
        std::fs::remove_file(&probe).unwrap();
        for (folder, mode) in [(&dir, 0o664), (&dir, 0o644), (&shared, 0o664), (&shared, 0o644)] {
            let path = folder.join("existing.mid");
            std::fs::write(&made, b"old contents").unwrap();
            std::fs::rename(&made, &path).unwrap();
            assert!(
                tool(&["chmod", "+a", "_www allow read"], &path) && tool(&["xattr", "-w", "com.apple.metadata:_kMDItemUserTags", "a tag"], &path)
            );
            let (before, name) = (carried(&path), path.to_str().unwrap());
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            if folder == &dir && mode == 0o664 {
                for refused in [check_export_target(name), write_file(name, b"new")] {
                    assert!(refused.is_err_and(|e| e.to_string().contains(GROUP_NOT_KEPT)), "{name}");
                    assert_eq!((std::fs::read(&path).unwrap().as_slice(), std::fs::metadata(&path).unwrap().gid()), (&b"old contents"[..], theirs));
                    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1, "nothing is left beside it");
                }
            } else {
                check_export_target(name).unwrap();
                write_file(name, b"new").unwrap();
                let now = std::fs::metadata(&path).unwrap();
                assert_eq!(std::fs::read(&path).unwrap(), b"new");
                assert_eq!((carried(&path), now.mode() & 0o777), (before, mode), "{name}");
                assert_eq!(now.gid() == theirs, folder == &shared, "{name}");
                assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1, "no temporary file is left");
            }
            std::fs::remove_file(&path).unwrap();
        }
        let _ = (std::fs::remove_dir_all(shared), std::fs::remove_dir_all(dir));
    }
    /// macOS: a quarantine mark the system puts on the new file doesn't stay when the old one had none.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_new_file_is_not_quarantined_when_the_old_one_was_not() {
        let dir = scratch("macos-quarantine");
        let (path, new) = (dir.join("existing.mid"), dir.join("new.part"));
        std::fs::write(&path, b"old").unwrap();
        let file = std::fs::File::create(&new).unwrap();
        assert!(tool(&["xattr", "-w", "com.apple.quarantine", "0081;5f000000;Test;"], &new));
        keep_permissions(&file, &path, Some(&Held::open(&path).unwrap())).unwrap();
        assert_eq!(carried(&new), carried(&path));
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// macOS: a file that can't be replaced whole is refused, with the reason and before anything is
    /// made beside it: one that is locked, one whose access list forbids deleting it (the new file
    /// would have that list too, and could not be taken away again), and one that can't be read.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_file_that_can_be_written_but_not_replaced_is_refused_with_the_reason() {
        let dir = scratch("macos-refused");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"old contents").unwrap();
        for (set, undo, reason) in [
            (&["chflags", "uchg"][..], &["chflags", "nouchg"][..], "locked"),
            (&["chmod", "+a", "everyone deny delete"], &["chmod", "-N"], "forbids deleting it"),
            (&["chmod", "200"], &["chmod", "600"], "denied"),
        ] {
            assert!(tool(set, &path), "{set:?}");
            // Root reads a file whatever its mode: there is nothing to refuse.
            let refused = reason != "denied" || std::fs::File::open(&path).is_err();
            let asked = if refused { check_export_target(path.to_str().unwrap()) } else { Ok(()) };
            let result = if refused { write_file(path.to_str().unwrap(), b"new") } else { Ok(()) };
            let left = std::fs::read_dir(&dir).unwrap().count();
            assert!(tool(undo, &path), "{undo:?}");
            for result in [asked, result] {
                assert!(!refused || result.is_err_and(|e| e.to_string().contains(reason)), "{set:?}");
            }
            assert_eq!(std::fs::read(&path).unwrap(), b"old contents");
            assert_eq!(left, 1, "nothing is left beside it: {set:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// macOS: one person's access taken off the list while the export is written, which leaves the mode as it was, is
    /// not given back by the new file.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_export_does_not_undo_a_macos_access_list_changed_while_it_was_written() {
        let dir = scratch("macos-acl-changed");
        let path = dir.join("existing.mid");
        std::fs::write(&path, b"old").unwrap();
        assert!(tool(&["chmod", "+a", "_www allow read"], &path));
        let found = std::fs::metadata(&path).unwrap();
        let result = replace_resolved(&path, Some(&found), b"new", false, |file, bytes| {
            assert!(tool(&["chmod", "-a", "_www allow read"], &path));
            std::io::Write::write_all(file, bytes)
        });
        assert!(result.is_err_and(|e| e.to_string().contains("changed while the new one was being written")));
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        assert!(!carried(&path).iter().any(|line| line.contains("_www")), "{:?}", carried(&path));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file is left");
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
        // The well-known SID of Anonymous Logon: an entry no folder hands down by default. Its
        // name is printed in the system's language, so the entry is told by the list changing.
        let inherited = icacls(&[]);
        icacls(&["/grant", "*S-1-5-7:(R)"]);
        let before = icacls(&[]);
        assert_ne!(before, inherited, "the grant added an entry of the file's own");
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
    /// preset's own owner, which grants nothing new. Where ACL support is missing it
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
        // The list is written straight into the kernel's attribute, so the test needs no `setfacl`
        // binary on the runner: version 2, then entries sorted as the kernel requires (owner, the
        // named user, group, mask, other), each a tag, permission bits and an id.
        let meta = std::fs::metadata(&file).unwrap();
        let (mode, uid) = (meta.mode(), meta.uid());
        let (owner, group, other) = (((mode >> 6) & 7) as u16, ((mode >> 3) & 7) as u16, (mode & 7) as u16);
        let none = u32::MAX;
        let mut acl = 2u32.to_le_bytes().to_vec();
        for (tag, perm, id) in [(0x01u16, owner, none), (0x02, 4, uid), (0x04, group, none), (0x10, group | 4, none), (0x20, other, none)] {
            acl.extend_from_slice(&tag.to_le_bytes());
            acl.extend_from_slice(&perm.to_le_bytes());
            acl.extend_from_slice(&id.to_le_bytes());
        }
        if let Err(err) = rustix::fs::setxattr(&file, "system.posix_acl_access", &acl, rustix::fs::XattrFlags::empty()) {
            assert!(std::env::var_os("CI").is_none(), "this filesystem has no ACLs ({err:?})");
            eprintln!("skipped: this filesystem has no ACLs ({err:?})");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let set = access_list(&file).unwrap();
        write_file_replacing(path, b"new").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        let kept = access_list(&file).unwrap();
        println!("comparing the access list before ({} bytes) and after ({} bytes) the save", set.len(), kept.len());
        assert_eq!(kept, set, "the replaced preset kept its access list");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Saving in place, as FreeBSD replaces a preset, keeps the same file. A write that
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
    /// new or replaced, leaves it alone. Where a replacement is written in place (the BSDs), that
    /// file is in the way of the copy such a save keeps, so replacing the preset is refused, naming
    /// it, and both files stay as they were.
    #[test]
    fn saving_keeps_a_users_file_named_like_the_saving_copy() {
        let dir = scratch("users-copy-name");
        let file = dir.join("vox.json");
        let theirs = dir.join("vox.json.old-while-saving");
        std::fs::write(&theirs, b"my own notes").unwrap();
        write_file_replacing(file.to_str().unwrap(), b"first").unwrap();
        let second = write_file_replacing(file.to_str().unwrap(), b"second");
        if cfg!(all(unix, not(any(target_os = "linux", target_os = "macos")))) {
            let err = second.expect_err("a replacement in place is refused while the user's file holds the copy's name").to_string();
            assert!(err.contains("old-while-saving"), "the refusal names the file in the way: {err}");
            assert_eq!(std::fs::read(&file).unwrap(), b"first", "the preset was not touched");
        } else {
            second.unwrap();
            assert_eq!(std::fs::read(&file).unwrap(), b"second");
        }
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
        // Unlocked, not only closed: a program another test is starting may have it open as well ([`FileLock`]).
        held.unlock().unwrap();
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

    /// A program started while a file is being saved has that file open too until it runs. The next save is not
    /// turned away because of it: the one before let the lock go, and did not only close the file.
    #[cfg(unix)]
    #[test]
    fn a_save_lets_its_lock_go_while_a_program_being_started_has_the_file() {
        use std::io::Write as _;
        let dir = scratch("in-place-inherited");
        let file = dir.join("vox.json");
        std::fs::write(&file, b"the old preset").unwrap();
        // What such a program holds is a second handle on the same open file.
        let inherited = std::cell::RefCell::new(Vec::new());
        let save = |bytes: &[u8]| {
            write_in_place(&file, bytes, |f, bytes| {
                inherited.borrow_mut().push(f.try_clone()?);
                f.write_all(bytes)
            })
        };
        save(b"first").unwrap();
        save(b"second").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"second");
        assert_eq!(inherited.borrow().len(), 2, "both are still open");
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

    /// Where this user may write a file but not change who may, Windows refuses the swap. The file is
    /// then written where it is: a shorter and a longer version both land whole, it keeps its access
    /// list, and nothing is left beside it.
    #[cfg(windows)]
    #[test]
    fn a_file_whose_access_list_cannot_be_changed_is_written_where_it_is() {
        let dir = scratch("no-change-of-access");
        let folder = access_for_tests::folder_without_change_of_access(&dir, "shared");
        let file = folder.join("vox.json");
        let path = file.to_str().unwrap();
        std::fs::write(&file, b"the old contents").unwrap();
        let access = || String::from_utf8_lossy(&std::process::Command::new("icacls").arg(&file).output().unwrap().stdout).into_owned();
        let (before, which) = (access(), Held::open(&file).unwrap());
        write_file(path, b"new").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        write_file_replacing(path, b"new and longer than the old contents").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"new and longer than the old contents");
        which.unchanged(&file).unwrap();
        assert_eq!(access(), before);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1, "nothing was left beside the file");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The same, with a write that fails halfway (a full disk): the old contents are kept beside the
    /// file while it is written, are back in it afterwards, and the copy is gone.
    #[cfg(windows)]
    #[test]
    fn a_write_that_fails_where_the_file_is_puts_the_old_contents_back() {
        let dir = scratch("no-change-fails");
        let folder = access_for_tests::folder_without_change_of_access(&dir, "shared");
        let file = folder.join("vox.json");
        for new in [&b"new"[..], b"new and a good deal longer than the old contents"] {
            std::fs::write(&file, b"the old contents").unwrap();
            let found = std::fs::metadata(&file).unwrap();
            let writes = std::cell::Cell::new(0);
            let result = replace_resolved(&file, Some(&found), new, false, |f, bytes| {
                writes.set(writes.get() + 1);
                // The first write is to the new file beside the old one, the second into the old one.
                if writes.get() == 1 {
                    return std::io::Write::write_all(f, bytes);
                }
                assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2, "the old contents are kept meanwhile");
                std::io::Write::write_all(f, &bytes[..bytes.len() - 1])?;
                Err(std::io::ErrorKind::StorageFull.into())
            });
            assert!(result.is_err());
            assert_eq!(writes.get(), 2, "the file was not written where it is");
            assert_eq!(std::fs::read(&file).unwrap(), b"the old contents");
            assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1, "nothing was left beside the file");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// If no copy of the old contents can be made, the file isn't touched.
    #[cfg(windows)]
    #[test]
    fn a_file_is_not_written_where_it_is_without_a_copy() {
        let dir = scratch("no-copy");
        let file = dir.join("vox.json");
        std::fs::write(&file, b"the old contents").unwrap();
        let held = Held::open(&file).unwrap();
        // The copy's name is taken.
        let taken = dir.join("taken");
        std::fs::write(&taken, b"someone's file").unwrap();
        assert!(write_over(&file, &held, &taken, |_| panic!("the file was written")).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"the old contents");
        assert_eq!(std::fs::read(&taken).unwrap(), b"someone's file");
        std::fs::remove_dir_all(&dir).unwrap();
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
        settle_failed_swap(&file, &tmp, &backup).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"old");
        assert!(!tmp.exists() && !backup.exists());
        // Old file gone, new one not moved in.
        std::fs::remove_file(&file).unwrap();
        std::fs::write(&tmp, b"new").unwrap();
        settle_failed_swap(&file, &tmp, &backup).unwrap();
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
            let path = super::clip_file(&dir.to_string_lossy(), "Take", "wav", &mut names, std::path::Path::exists).unwrap();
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
            let path = super::clip_file(&dir.to_string_lossy(), "Take", "wav", &mut names, on_disk).unwrap();
            assert_eq!(path, dir.join(want));
        }
        let before = looked.get();
        for _ in 0..1_000 {
            super::clip_file(&dir.to_string_lossy(), "Take", "wav", &mut names, on_disk).unwrap();
        }
        assert_eq!(looked.get() - before, 1_000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Names that are cut to the same one count on from each other too, and a short name counts for itself.
    #[test]
    fn long_names_cut_to_the_same_one_do_not_count_up_from_the_start_each_time() {
        let looked = std::cell::Cell::new(0usize);
        let on_disk = |_: &std::path::Path| {
            looked.set(looked.get() + 1);
            false
        };
        let mut names = super::ClipNames::default();
        let long = "\u{97f3}".repeat(100);
        for k in 0..500 {
            super::clip_file("clips", &format!("{long} {k}"), "wav", &mut names, on_disk).unwrap();
        }
        assert_eq!(super::clip_file("clips", "Take", "wav", &mut names, on_disk).unwrap(), std::path::Path::new("clips").join("Take.wav"));
        assert_eq!((looked.get(), names.taken.len()), (501, 501));
    }
}

#[cfg(test)]
mod wav_in_blocks_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use craft_audio::AudioBuffer;

    fn sound(channels: usize, frames: usize) -> AudioBuffer {
        let channel = |c: usize| (0..frames).map(|i| ((i * 7 + c * 31) % 1_999) as f32 / 500.0 - 2.0).collect();
        AudioBuffer { sample_rate: 48_000, channels: (0..channels).map(channel).collect() }
    }

    fn whole(audio: &AudioBuffer) -> Vec<u8> {
        craft_audio::encode(audio, &EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32)).unwrap()
    }

    /// What the encoder writes at once at most.
    struct Largest(std::io::Cursor<Vec<u8>>, usize);

    impl std::io::Write for Largest {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.1 = self.1.max(bytes.len());
            self.0.write(bytes)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl std::io::Seek for Largest {
        fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
            self.0.seek(to)
        }
    }

    #[test]
    fn audio_in_memory_is_written_a_block_at_a_time_as_the_same_file() {
        for channels in [1, 2, 6] {
            for frames in [0, 1, 65_535, 65_536, 65_537, 300_000] {
                let audio = sound(channels, frames);
                let out = encode_wav(Largest(std::io::Cursor::new(Vec::new()), 0), &audio).unwrap();
                assert!(out.0.get_ref() == &whole(&audio), "{channels} channels of {frames} samples");
                assert!(out.1 <= channels * 65_536 * 4, "{} bytes at once", out.1);
            }
        }
        let mut uneven = sound(2, 100);
        uneven.channels[1].pop();
        assert!(encode_wav(std::io::Cursor::new(Vec::new()), &uneven).is_err());
    }

    #[test]
    fn a_file_that_holds_the_same_audio_is_used_again_and_another_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let audio = sound(2, 100_000);
        let store = |audio: &AudioBuffer| store_wav(dir.path(), "Vox", audio, &|_| false, &mut |_, _| ()).unwrap();
        assert_eq!(store(&audio), ("Vox.wav".into(), true));
        assert_eq!(store(&audio), ("Vox.wav".into(), false));
        // One sample differs, at the start, the end, or past it: a file of its own each.
        let (mut first, mut last, mut longer) = (audio.clone(), audio.clone(), audio.clone());
        first.channels[0][0] += 0.5;
        last.channels[1][99_999] += 0.5;
        longer.channels.iter_mut().for_each(|c| c.push(0.0));
        for (audio, name) in [(&first, "Vox_01.wav"), (&last, "Vox_02.wav"), (&longer, "Vox_03.wav")] {
            assert_eq!(store(audio), (name.into(), true));
            assert_eq!(store(audio), (name.into(), false));
            assert!(std::fs::read(dir.path().join(name)).unwrap() == whole(audio));
        }
        assert!(std::fs::read(dir.path().join("Vox.wav")).unwrap() == whole(&audio));
        // One that can't be encoded leaves nothing behind.
        let mut uneven = audio.clone();
        uneven.channels[0].pop();
        assert!(store_wav(dir.path(), "Bad", &uneven, &|_| false, &mut |_, _| ()).is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 4);
    }
}

#[cfg(test)]
mod loudness_tests {
    use super::*;

    /// A session with one stereo track playing a 1 kHz tone of `amp` for 2 s.
    fn tone_session(amp: f32) -> Session {
        let mut e = crate::Engine::default();
        let sr = e.session().sample_rate.hz();
        let tone: Vec<f32> = (0..96_000).map(|i| amp * (std::f32::consts::TAU * 1000.0 * i as f32 / 48_000.0).sin()).collect();
        let s = e.session_mut();
        let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Tone"));
        let audio = AudioBuffer { sample_rate: sr, channels: vec![tone.clone(), tone] };
        let source = add_source(s, "tone", audio, None, FileFormat::Wav);
        let clip = Clip::audio(s.new_clip_id(), "tone", source, 0, 0, 96_000);
        crate::edit::place_clip(s, track, clip);
        s.clone()
    }

    /// The gain comes from the first pass. When the second pass renders louder (here the session
    /// changes between the passes, as a plugin that does not render the same twice would), the
    /// written true peak goes over the ceiling, and the outcome must say so instead of `Reached`.
    #[test]
    fn a_second_pass_over_the_ceiling_is_reported() {
        let dir = std::env::temp_dir().join(format!("soundcraft-io-ceiling-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32).with_dither(false);
        let target = LoudnessTarget { lufs: -16.0, true_peak_ceiling_db: -1.0 };
        let run = |louder: Option<f32>| {
            let quiet = Arc::new(tone_session(0.05));
            let name = if louder.is_some() { "Louder.wav" } else { "Mix.wav" };
            let mut b = Bounce::new(quiet, &dir.join(name), Range::new(0, 96_000), &opts, None, false, false).unwrap().with_loudness(target);
            // `step` clears `measuring` when the measuring pass ends.
            loop {
                if !b.measuring {
                    break;
                }
                assert!(b.step(|| false).unwrap().is_none());
            }
            if let Some(amp) = louder {
                b.session = soundcraft_mix::PreparedSendSession::owned(Arc::new(tone_session(amp)));
                b.render = soundcraft_mix::RangeRender::new(b.session.source(), None, b.range, 1024);
            }
            b.run().unwrap()
        };
        let same = run(None);
        assert_eq!(same.loudness, Some(LoudnessOutcome::Reached), "{same:?}");
        assert!(same.true_peak_db <= -1.0, "{same:?}");
        // 0.05 measured, 0.5 written: 20 dB louder than the gain was set for.
        let louder = run(Some(0.5));
        assert!(louder.true_peak_db > -1.0, "{louder:?}");
        assert_eq!(louder.loudness, Some(LoudnessOutcome::CeilingExceeded), "{louder:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
