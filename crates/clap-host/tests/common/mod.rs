//! Shared by the integration tests: builds the fixture plugin (a cdylib outside the workspace)
//! and installs it in a temp folder.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

mod install;

/// How many plugins the fixture library exports (`tests/fixture/src/lib.rs`, `factory_count`).
pub const FIXTURE_PLUGINS: usize = 13;

/// Builds the fixture once and returns a folder containing `Fixture.clap`.
pub fn fixture_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        // The test harness: scans read only this folder and `CLAP_PATH`, never the machine's
        // installed plugins.
        soundcraft_clap_host::set_system_folders(false);
        // From whichever crate's tests include this file, in `crates` or in `apps`.
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/clap-host/tests/fixture/Cargo.toml");
        // Integration tests get a temp folder from Cargo; unit tests (another crate's) don't, so
        // they use one beside their own binary (`target/<profile>/deps/..`), which `cargo clean`
        // clears, rather than the system's temp folder.
        let tmp = option_env!("CARGO_TARGET_TMPDIR").map_or_else(
            || {
                let exe = std::env::current_exe().expect("the test binary's path");
                exe.parent().and_then(Path::parent).map_or_else(std::env::temp_dir, |profile| profile.join("tmp"))
            },
            PathBuf::from,
        );
        let target = tmp.join("clap-fixture-target");
        // The fixture publishes its call counters into this folder of the build's private target
        // area (not the shared system temp folder); it takes the path at compile time.
        let counters = tmp.join("clap-fixture-counters");
        std::fs::create_dir_all(&counters).expect("create the counters folder");
        let lib = if cfg!(target_os = "macos") {
            "libclap_fixture.dylib"
        } else if cfg!(windows) {
            "clap_fixture.dll"
        } else {
            "libclap_fixture.so"
        };
        let dir = tmp.join(format!("clap-fixture-install-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let destination = if cfg!(target_os = "macos") {
            // Install as a real macOS bundle to exercise bundle resolution.
            let exe = dir.join("vendor/Fixture.clap/Contents/MacOS");
            std::fs::create_dir_all(&exe).unwrap();
            exe.join("Fixture")
        } else {
            std::fs::create_dir_all(dir.join("vendor")).unwrap();
            dir.join("vendor/Fixture.clap")
        };
        install::build_and_copy(&manifest, &target, lib, &destination, &[("SOUNDCRAFT_FIXTURE_COUNTERS_DIR", &counters)]);
        assert_eq!(soundcraft_clap_host::add_search_dir(&dir), FIXTURE_PLUGINS);
        dir
    })
}
