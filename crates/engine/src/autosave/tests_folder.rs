//! Emptying a claimed autosave folder ([`Folder`]).

use super::folder::Folder;
use super::{Claim, LOCK, SESSION};
use crate::file_access::{AutomationRoots, confine};
use std::path::{Path, PathBuf};

const TAKE: &str = "Audio Files/take.wav";

fn new_folder(dir: &Path) {
    std::fs::create_dir_all(dir.join("Audio Files")).unwrap();
    for name in [LOCK, SESSION, TAKE, "clearing-1-0"] {
        std::fs::write(dir.join(name), "kept").unwrap();
    }
}

fn start(name: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let base = tempfile::Builder::new().prefix(name).tempdir().unwrap();
    let (dir, other) = (base.path().join("root").join("work"), base.path().join("other").join("work"));
    new_folder(&dir);
    new_folder(&other);
    (base, dir, other)
}

fn whole(dir: &Path) -> bool {
    [LOCK, SESSION, TAKE].iter().all(|name| dir.join(name).is_file())
}

/// Make `link` lead to the folder `to`; `false` when the system refuses.
fn link(to: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(to, link).is_ok();
    // (needs no rights, unlike a symbolic link)
    #[cfg(windows)]
    return std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(to).output().unwrap().status.success();
}

/// Put a link to `other` where `dir` is. Windows refuses to move a folder with an open file in it,
/// so there it is emptied and deleted instead.
fn replace(dir: &Path, other: &Path) -> bool {
    let moved = if cfg!(windows) { std::fs::remove_dir_all(dir) } else { std::fs::rename(dir, dir.with_extension("moved")) };
    moved.is_ok() && link(other, dir)
}

#[test]
fn a_discard_deletes_only_what_is_in_the_claimed_folder() {
    for parent in [false, true] {
        let (_base, dir, other) = start("soundcraft-claimed");
        let claim = Claim::take(&dir).unwrap();
        let replaced = if parent { replace(dir.parent().unwrap(), other.parent().unwrap()) } else { replace(&dir, &other) };
        assert!(replaced, "parent: {parent}");
        claim.discard();
        assert!(whole(&other), "parent: {parent}");
    }
}

#[test]
fn an_opened_folder_stays_the_same_one() {
    for parent in [false, true] {
        let (_base, dir, other) = start("soundcraft-opened");
        let claim = Claim::take(&dir).unwrap();
        let folder = Folder::open(&dir, &claim.lock, LOCK).unwrap();
        let replaced = if parent { replace(dir.parent().unwrap(), other.parent().unwrap()) } else { replace(&dir, &other) };
        assert_eq!(replaced, cfg!(unix), "parent: {parent}");
        assert!(folder.remove(SESSION) && folder.clear() && folder.remove(LOCK));
        assert!(whole(&other), "parent: {parent}");
    }
}

/// The way to it may be a link, the folder itself is none.
#[test]
fn a_link_to_a_folder_is_not_opened() {
    let (base, dir, other) = start("soundcraft-linked");
    let way = base.path().join("way");
    assert!(replace(&dir, &other) && link(other.parent().unwrap(), &way));
    let claim = Claim::take(&way.join("work")).unwrap();
    assert!(Folder::open(&dir, &claim.lock, LOCK).is_none());
    assert!(claim.discard() && !other.exists());
}

#[test]
fn a_discard_deletes_all_of_a_folder_and_follows_no_link_in_it() {
    let (_base, dir, other) = start("soundcraft-whole");
    assert!(link(&other, &dir.join("Audio Files").join("link")) && link(&other, &dir.join("link")));
    std::fs::create_dir_all(dir.join("a/b/c")).unwrap();
    assert!(Claim::take(&dir).unwrap().discard());
    assert!(!dir.exists() && whole(&other));
}

#[test]
fn a_session_that_cannot_be_deleted_keeps_its_audio() {
    let (_base, dir, _) = start("soundcraft-stuck");
    std::fs::remove_file(dir.join(SESSION)).unwrap();
    // (a folder can't be deleted as a file)
    std::fs::create_dir_all(dir.join(SESSION).join("inside")).unwrap();
    assert!(!Claim::take(&dir).unwrap().discard());
    assert!(dir.join(TAKE).is_file() && dir.join(LOCK).is_file());
}

/// Claimed while a folder on the way was a link that leads out of the automation roots.
#[test]
fn a_folder_outside_the_roots_is_not_emptied() {
    let (base, dir, other) = start("soundcraft-roots");
    let root = base.path().join("root");
    let roots = AutomationRoots::new(&[&root], &[&root]).unwrap();
    confine(roots.as_ref(), || {
        let to_other = root.join("way");
        assert!(link(other.parent().unwrap(), &to_other));
        let claim = Claim::take(&to_other.join("work")).unwrap();
        assert!(!claim.discard() && whole(&other));
        assert!(Claim::take(&dir).unwrap().discard());
    });
}
