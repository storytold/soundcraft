//! Shared by the integration tests: builds the fixture plugin (a cdylib outside the workspace)
//! and installs it as a `.vst3` bundle in a temp folder.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

pub(crate) fn cargo_build(manifest: &Path, target: &Path, features: Option<&str>, what: &str) {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let mut cmd = Command::new(cargo);
    cmd.args(["build", "--quiet", "--manifest-path"]).arg(manifest).arg("--target-dir").arg(target).env_remove("RUSTFLAGS");
    if let Some(features) = features {
        cmd.arg("--features").arg(features);
    }
    let st = cmd.status().expect("run cargo");
    assert!(st.success(), "building the {what} failed");
}

pub(crate) fn install_fixture(target: &Path, dir: PathBuf, bundle_name: &str, dependency: Option<PathBuf>) -> PathBuf {
    let (lib, folder, exe) = if cfg!(target_os = "macos") {
        ("libvst3_fixture.dylib", "MacOS", bundle_name.to_string())
    } else if cfg!(windows) {
        ("vst3_fixture.dll", "x86_64-win", format!("{bundle_name}.vst3"))
    } else {
        ("libvst3_fixture.so", if cfg!(target_arch = "aarch64") { "aarch64-linux" } else { "x86_64-linux" }, format!("{bundle_name}.so"))
    };
    let built = target.join("debug").join(lib);
    let _ = std::fs::remove_dir_all(&dir);
    // Install as a real bundle to exercise bundle resolution and the module entry.
    let bin = dir.join("vendor").join(format!("{bundle_name}.vst3")).join("Contents").join(folder);
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::copy(&built, bin.join(exe)).unwrap();
    if let Some(dep) = dependency {
        std::fs::copy(dep, bin.join("vst3_fixture_dependency.dll")).unwrap();
    }
    dir
}

/// Builds the fixture once and returns a folder containing `Fixture.vst3`.
pub fn fixture_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture/Cargo.toml");
        let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("vst3-fixture-target");
        cargo_build(&manifest, &target, None, "VST3 fixture");
        let dir = install_fixture(
            &target,
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("vst3-fixture-install-{}", std::process::id())),
            "Fixture",
            None,
        );
        assert_eq!(soundcraft_vst3_host::add_search_dir(&dir), 6);
        dir
    })
}
