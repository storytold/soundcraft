//! Publish complete Track Bounce renders without replacing an existing destination.

use crate::{EngineError, Result};
use std::path::{Path, PathBuf};

fn io(message: impl ToString) -> EngineError {
    EngineError::Io(message.to_string())
}

pub(crate) fn preflight(target: &Path) -> Result<()> {
    crate::file_access::check_write(target).map_err(io)?;
    if target.file_name().and_then(|n| n.to_str()).is_none() {
        return Err(io("Track Bounce destination requires a name"));
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        match std::fs::symlink_metadata(target) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(io(err)),
            Ok(_) => return Err(io(format!("Track Bounce destination already exists: {}", target.display()))),
        }
        let parent = target.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        if !std::fs::metadata(parent).is_ok_and(|m| m.is_dir()) {
            return Err(io("Track Bounce destination parent must already exist and be writable"));
        }
        #[cfg(unix)]
        {
            use rustix::fs::{Access, AtFlags, CWD, accessat};
            accessat(CWD, parent, Access::WRITE_OK | Access::EXEC_OK, AtFlags::empty()).map_err(io)?;
        }
    }
    Ok(())
}

fn check_canceled(canceled: &impl Fn() -> bool) -> Result<()> {
    if canceled() { Err(io("Track Bounce canceled before publication")) } else { Ok(()) }
}

pub(crate) fn deliver(
    paths: &[PathBuf],
    batch: Option<&Path>,
    canceled: &impl Fn() -> bool,
    mut encode: impl FnMut(usize) -> Result<Vec<u8>>,
) -> Result<Vec<usize>> {
    check_canceled(canceled)?;
    let first = paths.first().ok_or_else(|| io("nothing to bounce"))?;
    let target = batch.unwrap_or(first);
    preflight(target)?;
    #[cfg(target_arch = "wasm32")]
    {
        if batch.is_some() || paths.len() != 1 {
            return Err(io("the browser accepts only a single downloaded file"));
        }
        let bytes = encode(0)?;
        check_canceled(canceled)?;
        crate::io::write_file(&first.to_string_lossy(), &bytes)?;
        Ok(vec![bytes.len()])
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use rustix::fs::{Mode, OFlags, fstat, open, openat};
        use std::io::Write;

        let parent = target.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        let parent = std::fs::canonicalize(parent).map_err(io)?;
        let name = target.file_name().ok_or_else(|| io("missing destination name"))?;
        let canonical_target = parent.join(name);
        crate::file_access::check_write(&canonical_target).map_err(io)?;
        let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        let parent_fd = open(&parent, dir_flags, Mode::empty()).map_err(io)?;
        let original_parent = fstat(&parent_fd).map_err(io)?;
        // Keep the name but never recursively delete through a path that could
        // refer to a different directory after the destination parent moves.
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut staging = None;
        for _ in 0..128 {
            let name = format!(".soundcraft-track-bounce-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
            match rustix::fs::mkdirat(&parent_fd, name.as_str(), Mode::from_raw_mode(0o700)) {
                Ok(()) => {
                    staging = Some(name);
                    break;
                }
                Err(rustix::io::Errno::EXIST) => continue,
                Err(err) => return Err(io(err)),
            }
        }
        let staging = staging.ok_or_else(|| io("Cannot reserve a staging directory"))?;
        let stage_name = std::ffi::OsStr::new(&staging);
        let stage_fd = openat(&parent_fd, stage_name, dir_flags, Mode::empty()).map_err(io)?;

        let mut cleanup =
            Cleanup { parent: &parent_fd, name: stage_name, stage: &stage_fd, payload: None, files: Vec::new(), batch: batch.is_some() };
        let payload_name = "payload";
        if batch.is_some() {
            rustix::fs::mkdirat(&stage_fd, payload_name, Mode::from_raw_mode(0o777)).map_err(io)?;
        }
        cleanup.payload = if batch.is_some() { Some(openat(&stage_fd, payload_name, dir_flags, Mode::empty()).map_err(io)?) } else { None };
        let mut sizes = Vec::with_capacity(paths.len());
        for (index, path) in paths.iter().enumerate() {
            check_canceled(canceled)?;
            crate::file_access::check_write(path).map_err(io)?;
            let bytes = encode(index)?;
            check_canceled(canceled)?;
            let (dir, file_name) = if let Some(payload_dir) = &cleanup.payload {
                if path.parent() != batch {
                    return Err(io("an output filename is outside the delivery folder"));
                }
                (payload_dir, path.file_name().ok_or_else(|| io("invalid planned filename"))?)
            } else {
                if paths.len() != 1 {
                    return Err(io("more than one file requires a new delivery folder"));
                }
                (&stage_fd, std::ffi::OsStr::new(payload_name))
            };
            let mode = Mode::from_raw_mode(0o666);
            let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW;
            let mut file = std::fs::File::from(openat(dir, file_name, flags, mode).map_err(io)?);
            cleanup.files.push(file_name.to_owned());
            file.write_all(&bytes).and_then(|()| craft_atomic::sync_file(&file)).map_err(io)?;
            sizes.push(bytes.len());
        }
        if let Some(dir) = &cleanup.payload {
            // File bytes and directory entries are durable before the atomic namespace update.
            rustix::fs::fsync(dir).map_err(io)?;
        }
        check_canceled(canceled)?;
        preflight(target)?;
        crate::file_access::check_write(&canonical_target).map_err(io)?;
        let current_parent = rustix::fs::stat(&parent).map_err(io)?;
        if current_parent.st_dev != original_parent.st_dev || current_parent.st_ino != original_parent.st_ino {
            return Err(io("Track Bounce destination parent changed during rendering"));
        }
        check_canceled(canceled)?;
        // Atomic commit point. Never roll back a completed delivery on a later sync failure.
        match publish(&stage_fd, payload_name, &parent_fd, name) {
            Ok(()) => {
                cleanup.files.clear();
                cleanup.batch = false;
            }
            Err(e) if super::no_replace_unsupported(&e.into()) => {
                copy_exclusive(&cleanup, name)
                    .map_err(|e| io(format!("Exclusive copy failed. Check {} for incomplete output: {e}", target.display())))?;
            }
            Err(e) => return Err(io(format!("Track Bounce could not publish {} without replacement: {e}", target.display()))),
        }
        if let Err(err) = rustix::fs::fsync(&parent_fd) {
            log::warn!("Track Bounce completed, but the destination directory could not be synced: {err}");
        }
        Ok(sizes)
    }
    #[cfg(windows)]
    {
        use std::io::Write;
        use std::os::windows::fs::OpenOptionsExt;
        let parent = target.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new(".")).canonicalize().map_err(io)?;
        let target = parent.join(target.file_name().ok_or_else(|| io("missing destination name"))?);
        crate::file_access::check_write(&target).map_err(io)?;
        // FILE_FLAG_BACKUP_SEMANTICS opens a directory. Omit FILE_SHARE_DELETE
        // so the parent cannot be moved out from under this delivery.
        let _parent = std::fs::OpenOptions::new().read(true).share_mode(3).custom_flags(0x0200_0000).open(&parent).map_err(io)?;
        let stage = tempfile::Builder::new().prefix(".soundcraft-track-bounce-").tempdir_in(&parent).map_err(io)?;
        let payload = stage.path().join("payload");
        if batch.is_some() {
            std::fs::create_dir(&payload).map_err(io)?;
        }
        let mut sizes = Vec::with_capacity(paths.len());
        for (index, path) in paths.iter().enumerate() {
            check_canceled(canceled)?;
            crate::file_access::check_write(path).map_err(io)?;
            let file = if batch.is_some() && path.parent() == batch {
                payload.join(path.file_name().ok_or_else(|| io("invalid planned filename"))?)
            } else if batch.is_none() && paths.len() == 1 {
                payload.clone()
            } else {
                return Err(io("invalid delivery folder"));
            };
            let bytes = encode(index)?;
            check_canceled(canceled)?;
            let mut out = std::fs::File::create_new(file).map_err(io)?;
            out.write_all(&bytes).and_then(|()| craft_atomic::sync_file(&out)).map_err(io)?;
            sizes.push(bytes.len());
        }
        preflight(&target)?;
        check_canceled(canceled)?;
        // Same volume, no REPLACE_EXISTING or COPY_ALLOWED.
        winsafe::MoveFileEx(
            payload.to_str().ok_or_else(|| io("invalid staging path"))?,
            Some(target.to_str().ok_or_else(|| io("invalid destination path"))?),
            winsafe::co::MOVEFILE::WRITE_THROUGH,
        )
        .map_err(io)?;
        Ok(sizes)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows, target_arch = "wasm32")))]
    {
        let _ = encode;
        Err(io("native atomic Track Bounce delivery is supported on macOS, Windows and Linux"))
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn publish(stage: impl std::os::fd::AsFd, payload: &str, parent: impl std::os::fd::AsFd, name: &std::ffi::OsStr) -> rustix::io::Result<()> {
    // NOREPLACE also refuses paths created after our preflight but before this call.
    rustix::fs::renameat_with(stage, payload, parent, name, rustix::fs::RenameFlags::NOREPLACE)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
struct Cleanup<'a> {
    parent: &'a std::os::fd::OwnedFd,
    name: &'a std::ffi::OsStr,
    stage: &'a std::os::fd::OwnedFd,
    payload: Option<std::os::fd::OwnedFd>,
    files: Vec<std::ffi::OsString>,
    batch: bool,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        use rustix::fs::{AtFlags, fstat, statat, unlinkat};
        let dir = self.payload.as_ref().unwrap_or(self.stage);
        for file in &self.files {
            let _ = unlinkat(dir, file.as_os_str(), AtFlags::empty());
        }
        if self.batch
            && let Some(payload) = &self.payload
            && let (Ok(actual), Ok(held)) = (statat(self.stage, "payload", AtFlags::SYMLINK_NOFOLLOW), fstat(payload))
            && (actual.st_dev, actual.st_ino) == (held.st_dev, held.st_ino)
        {
            let _ = unlinkat(self.stage, "payload", AtFlags::REMOVEDIR);
        }
        if let (Ok(actual), Ok(held)) = (statat(self.parent, self.name, AtFlags::SYMLINK_NOFOLLOW), fstat(self.stage))
            && (actual.st_dev, actual.st_ino) == (held.st_dev, held.st_ino)
        {
            let _ = unlinkat(self.parent, self.name, AtFlags::REMOVEDIR);
        }
    }
}

// FAT-family volumes may lack exclusive rename. As with Bounce Mix, copy
// from the completed staging files to exclusive handles. Never rename over
// a placeholder or delete a public path on error.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn copy_exclusive(stage: &Cleanup<'_>, name: &std::ffi::OsStr) -> std::io::Result<()> {
    use rustix::fs::{Mode, OFlags, mkdirat, openat};
    let destination = if stage.batch {
        mkdirat(stage.parent, name, Mode::from_raw_mode(0o777))?;
        Some(openat(stage.parent, name, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?)
    } else {
        None
    };
    for file in &stage.files {
        let mut source = std::fs::File::from(openat(
            stage.payload.as_ref().unwrap_or(stage.stage),
            file.as_os_str(),
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let dst = if stage.batch { file.as_os_str() } else { name };
        let mut output = std::fs::File::from(openat(
            destination.as_ref().unwrap_or(stage.parent),
            dst,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o666),
        )?);
        if std::io::copy(&mut source, &mut output)? != source.metadata()?.len() {
            return Err(std::io::Error::other("incomplete bounce copy"));
        }
        craft_atomic::sync_file(&output)?;
    }
    if let Some(dir) = destination {
        rustix::fs::fsync(dir)?;
    }
    Ok(())
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn exclusive_rename_refuses_even_an_empty_folder_created_after_preflight() {
        let temp = tempfile::tempdir().unwrap();
        let dir = std::fs::File::open(temp.path()).unwrap();
        let target = temp.path().join("delivery");
        preflight(&target).unwrap();
        std::fs::create_dir(temp.path().join("staged")).unwrap();
        std::fs::write(temp.path().join("staged/audio.wav"), b"staged").unwrap();
        std::fs::create_dir(&target).unwrap();
        assert!(publish(&dir, "staged", &dir, std::ffi::OsStr::new("delivery")).is_err());
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
        assert!(temp.path().join("staged/audio.wav").is_file());
    }

    #[test]
    fn copy_fallback_is_exclusive_for_files_and_folders() {
        use rustix::fs::{Mode, OFlags, open};
        for batch in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let stage = temp.path().join("stage");
            std::fs::create_dir(&stage).unwrap();
            let open_dir = |p: &Path| open(p, OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty()).unwrap();
            let parent = open_dir(temp.path());
            let dir = open_dir(&stage);
            let payload = batch.then(|| {
                std::fs::create_dir(stage.join("payload")).unwrap();
                open_dir(&stage.join("payload"))
            });
            let file = if batch { "track.wav" } else { "payload" };
            std::fs::write(if batch { stage.join("payload").join(file) } else { stage.join(file) }, b"render").unwrap();
            let cleanup = Cleanup { parent: &parent, name: "stage".as_ref(), stage: &dir, payload, files: vec![file.into()], batch };
            let name = std::ffi::OsStr::new("delivery");
            copy_exclusive(&cleanup, name).unwrap();
            let mut output = temp.path().join(name);
            if batch {
                output.push(file);
            }
            assert_eq!(std::fs::read(&output).unwrap(), b"render");
            std::fs::write(&output, b"winner").unwrap();
            assert!(copy_exclusive(&cleanup, name).is_err());
            assert_eq!(std::fs::read(&output).unwrap(), b"winner");
            drop(cleanup);
            assert!(!stage.exists());
        }
    }

    #[test]
    fn parent_swap_does_not_clean_up_a_replacement_directory() {
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().join("original");
        let moved = temp.path().join("moved");
        std::fs::create_dir(&parent).unwrap();
        let result = deliver(&[parent.join("track.wav")], None, &|| false, |_| {
            let name = std::fs::read_dir(&parent).unwrap().next().unwrap().unwrap().file_name();
            std::fs::rename(&parent, &moved).unwrap();
            std::fs::create_dir_all(parent.join(&name)).unwrap();
            std::fs::write(parent.join(name).join("payload"), b"winner").unwrap();
            Ok(vec![1])
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read_dir(moved).unwrap().count(), 0);
        let decoy = std::fs::read_dir(parent).unwrap().next().unwrap().unwrap().path();
        assert_eq!(std::fs::read(decoy.join("payload")).unwrap(), b"winner");
    }

    #[test]
    fn late_collision_keeps_other_owner_and_never_exposes_staged_files() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("batch");
        let paths = [target.join("one.wav"), target.join("two.wav")];
        let result = deliver(&paths, Some(&target), &|| false, |i| {
            assert!(!paths[0].exists());
            if i == 1 {
                std::fs::create_dir(&target).unwrap();
                std::fs::write(target.join("external"), b"not ours").unwrap();
            }
            Ok(vec![1, 2, 3])
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(target.join("external")).unwrap(), b"not ours");
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 1);
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
    }
}
