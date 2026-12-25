//! Builds the fixture plugin (a cdylib outside the workspace) and installs it as a `.vst3`
//! bundle in a temp folder. Safe code only, so crates that forbid `unsafe` (`mix`) can include
//! this file on its own.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[path = "install.rs"]
mod install;

/// Builds the fixture once and returns a folder containing `Fixture.vst3`.
pub fn fixture_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        // The test harness: scans read only this folder and `VST3_PATH`, never the machine's
        // installed plugins.
        soundcraft_vst3_host::set_system_folders(false);
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../vst3-host/tests/fixture/Cargo.toml");
        // Integration tests get a temp folder from Cargo; unit tests (another crate's) don't, so
        // they use one beside their own binary, as the CLAP fixture does.
        let tmp = option_env!("CARGO_TARGET_TMPDIR").map_or_else(
            || {
                let exe = std::env::current_exe().expect("the test binary's path");
                exe.parent().and_then(Path::parent).map_or_else(std::env::temp_dir, |profile| profile.join("tmp"))
            },
            PathBuf::from,
        );
        let target = tmp.join("vst3-fixture-target");
        let (lib, folder, exe) = if cfg!(target_os = "macos") {
            ("libvst3_fixture.dylib", "MacOS", "Fixture")
        } else if cfg!(windows) {
            ("vst3_fixture.dll", "x86_64-win", "Fixture.vst3")
        } else {
            ("libvst3_fixture.so", if cfg!(target_arch = "aarch64") { "aarch64-linux" } else { "x86_64-linux" }, "Fixture.so")
        };
        let dir = tmp.join(format!("vst3-fixture-install-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // Install as a real bundle to exercise bundle resolution and the module entry.
        let bin = dir.join("vendor/Fixture.vst3/Contents").join(folder);
        std::fs::create_dir_all(&bin).unwrap();
        install::build_and_copy(&manifest, &target, lib, &bin.join(exe));
        assert_eq!(soundcraft_vst3_host::add_search_dir(&dir), 10);
        dir
    })
}

/// Path of the installed fixture library (call after `fixture_dir`).
#[allow(dead_code)]
pub fn fixture_library() -> PathBuf {
    let dir = fixture_dir();
    if cfg!(target_os = "macos") {
        dir.join("vendor/Fixture.vst3/Contents/MacOS/Fixture")
    } else if cfg!(windows) {
        dir.join("vendor/Fixture.vst3/Contents/x86_64-win/Fixture.vst3")
    } else {
        let arch = if cfg!(target_arch = "aarch64") { "aarch64-linux" } else { "x86_64-linux" };
        dir.join("vendor/Fixture.vst3/Contents").join(arch).join("Fixture.so")
    }
}
