//! Track Bounce publication. A batch becomes visible with one exclusive directory rename.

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
        if !std::fs::metadata(parent).is_ok_and(|m| m.is_dir() && !m.permissions().readonly()) {
            return Err(io("Track Bounce destination parent must already exist and be writable"));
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
        let stage = tempfile::Builder::new().prefix(".soundcraft-track-bounce-").tempdir_in(&parent).map_err(io)?;
        let stage_name = stage.path().file_name().ok_or_else(|| io("cannot determine staging name"))?;
        let stage_fd = openat(&parent_fd, stage_name, dir_flags, Mode::empty()).map_err(io)?;

        let payload_name = "payload";
        if batch.is_some() {
            rustix::fs::mkdirat(&stage_fd, payload_name, Mode::RUSR | Mode::WUSR | Mode::XUSR).map_err(io)?;
        }
        let payload_dir = if batch.is_some() { Some(openat(&stage_fd, payload_name, dir_flags, Mode::empty()).map_err(io)?) } else { None };
        let mut sizes = Vec::with_capacity(paths.len());
        for (index, path) in paths.iter().enumerate() {
            check_canceled(canceled)?;
            crate::file_access::check_write(path).map_err(io)?;
            let bytes = encode(index)?;
            check_canceled(canceled)?;
            let (dir, file_name) = if let Some(payload_dir) = &payload_dir {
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
            let mode = Mode::RUSR | Mode::WUSR;
            let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW;
            let mut file = std::fs::File::from(openat(dir, file_name, flags, mode).map_err(io)?);
            file.write_all(&bytes).and_then(|()| file.sync_all()).map_err(io)?;
            sizes.push(bytes.len());
        }
        if let Some(dir) = payload_dir {
            // File bytes and directory entries are durable before the atomic namespace update.
            std::fs::File::from(dir).sync_all().map_err(io)?;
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
        publish(&stage_fd, payload_name, &parent_fd, name)
            .map_err(|e| io(format!("Track Bounce could not publish {} without replacement: {e}", target.display())))?;
        if let Err(err) = std::fs::File::from(parent_fd).sync_all() {
            log::warn!("Track Bounce completed, but the destination directory could not be synced: {err}");
        }
        Ok(sizes)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_arch = "wasm32")))]
    {
        let _ = encode;
        Err(io("native atomic Track Bounce delivery is supported on macOS and Linux"))
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn publish(stage: impl std::os::fd::AsFd, payload: &str, parent: impl std::os::fd::AsFd, name: &std::ffi::OsStr) -> rustix::io::Result<()> {
    // NOREPLACE also refuses paths created after our preflight but before this call.
    rustix::fs::renameat_with(stage, payload, parent, name, rustix::fs::RenameFlags::NOREPLACE)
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
