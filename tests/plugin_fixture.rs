//! Shared by the plugin host, engine and UI tests.

use std::fs::{self, File};
use std::path::Path;
use std::process::Command;

pub(super) fn build_and_copy(manifest: &Path, target: &Path, library: &str, destination: &Path) {
    fs::create_dir_all(target).unwrap();
    // Cargo releases its build lock before we copy. Keep other test processes from
    // rebuilding in this target until the library is in our private install folder.
    let lock = File::options().read(true).write(true).create(true).truncate(false).open(target.join(".install.lock")).unwrap();
    lock.lock().expect("lock the fixture target");

    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let status = Command::new(cargo)
        .args(["build", "--quiet", "--manifest-path"])
        .arg(manifest)
        .arg("--target-dir")
        .arg(target)
        .env_remove("RUSTFLAGS")
        .status()
        .expect("run cargo");
    assert!(status.success(), "building the fixture at {} failed", manifest.display());
    fs::copy(target.join("debug").join(library), destination).unwrap();
}
