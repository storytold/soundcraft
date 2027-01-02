//! Builds a fixture plugin and installs it, one test process at a time. The same file as in
//! `crates/clap-host/tests/common`: a test binary that loads both fixtures would otherwise load one
//! file as two modules.

/// Builds the fixture plugin in `target` (with the environment variables `envs`, for the build) and
/// copies the library to `destination`.
pub fn build_and_copy(
    manifest: &std::path::Path,
    target: &std::path::Path,
    library: &str,
    destination: &std::path::Path,
    envs: &[(&str, &std::path::Path)],
) {
    std::fs::create_dir_all(target).unwrap();
    // Cargo releases its build lock before we copy. Keep other test processes from
    // rebuilding in this target until the library is in our private install folder.
    let lock = std::fs::File::options().read(true).write(true).create(true).truncate(false).open(target.join(".install.lock")).unwrap();
    lock.lock().expect("lock the fixture target");

    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let status = std::process::Command::new(cargo)
        .envs(envs.iter().copied())
        .args(["build", "--quiet", "--manifest-path"])
        .arg(manifest)
        .arg("--target-dir")
        .arg(target)
        .env_remove("RUSTFLAGS")
        .status()
        .expect("run cargo");
    assert!(status.success(), "building the fixture at {} failed", manifest.display());
    std::fs::copy(target.join("debug").join(library), destination).unwrap();
}
