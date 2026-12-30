//! Nightly-v1 bootstrap and profile fencing via `craft-nightly`.
//!
//! Selected before logging, updates, fonts or saved state. Direct launches of a nightly build
//! self-isolate into `craft_nightly::canonical_profile_root("orion-studio")`; launcher launches
//! pass `--launch-profile nightly-v1 --profile-root <dir> -- <args...>`. Stable builds keep
//! their original arguments and directory policy.

use std::ffi::OsString;
use std::path::PathBuf;

use craft_nightly::{AppProfileSpec, Launch, Profile, ProfileError, StartupOptions};

use crate::build_flavor;

const APP_ID: &str = "orion-studio";
const DISPLAY_NAME: &str = "Orion-Studio";
const STABLE_DIR_NAMES: &[&str] = &["orion-studio", "Orion-Studio"];
const STABLE_PACKAGE_ID: &str = "io.github.declic29.orion-studio";
const NIGHTLY_PACKAGE_ID: &str = "io.github.declic29.orion-studio.nightly";
const FORBIDDEN_ENV_VARS: &[&str] = &[crate::env::CONFIG_DIR];
const PORTABLE_MARKERS: &[&str] = &[crate::config::PORTABLE_MARKER];
const FOLDER_ONLY_ENTRIES: &[&str] = &["Autosave", "Presets", "Templates", "logs"];

static STABLE: Profile = Profile::Stable;

pub fn current() -> &'static Profile {
    craft_nightly::current().unwrap_or(&STABLE)
}

fn non_empty_abs_env(env: &impl Fn(&str) -> Option<OsString>, key: &str) -> Option<PathBuf> {
    let value = env(key)?;
    if value.is_empty() {
        return None;
    }
    let path = PathBuf::from(value);
    path.is_absolute().then_some(path)
}

fn extra_forbidden_roots_with(env: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let mut roots = Vec::new();

    #[cfg(target_os = "windows")]
    {
        // The MSI's default per-user and per-machine folders (install-policy.wxi).
        if let Some(local) = non_empty_abs_env(&env, "LOCALAPPDATA") {
            roots.push(local.join("Programs").join("ArtCraft").join("Orion-Studio"));
        }
        if let Some(profile) = non_empty_abs_env(&env, "USERPROFILE") {
            roots.push(profile.join("AppData").join("Local").join("Programs").join("ArtCraft").join("Orion-Studio"));
        }
        for key in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(base) = non_empty_abs_env(&env, key) {
                roots.push(base.join("ArtCraft").join("Orion-Studio"));
            }
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        roots.extend(["/usr/bin/orion-studio", "/usr/local/bin/orion-studio", "/opt/orion-studio"].map(PathBuf::from));
        // The stable Flatpak keeps its data in its own per-app folder.
        if let Some(home) = non_empty_abs_env(&env, "HOME") {
            roots.push(home.join(".var/app/io.github.declic29.orion-studio"));
        }
    }

    #[cfg(target_os = "macos")]
    {
        roots.push(PathBuf::from("/Applications/Orion-Studio.app"));
        if let Some(home) = non_empty_abs_env(&env, "HOME") {
            let library = home.join("Library");
            roots.push(library.join("Preferences/io.github.declic29.orion-studio.plist"));
            roots.push(library.join("Saved Application State/io.github.declic29.orion-studio.savedState"));
            roots.push(home.join("Applications/Orion-Studio.app"));
        }
    }

    #[cfg(not(any(unix, target_os = "windows")))]
    let _ = env;

    roots
}

fn spec_with(env: impl Fn(&str) -> Option<OsString>) -> AppProfileSpec {
    AppProfileSpec {
        app_id: APP_ID,
        display_name: DISPLAY_NAME,
        stable_dir_names: STABLE_DIR_NAMES,
        stable_package_id: STABLE_PACKAGE_ID,
        nightly_package_id: NIGHTLY_PACKAGE_ID,
        profile_root_env: None,
        forbidden_env_vars: FORBIDDEN_ENV_VARS,
        portable_markers: PORTABLE_MARKERS,
        folder_only_entries: FOLDER_ONLY_ENTRIES,
        extra_forbidden_roots: extra_forbidden_roots_with(env),
    }
}

pub fn spec() -> AppProfileSpec {
    spec_with(|key| std::env::var_os(key))
}

pub fn prepare(args: impl IntoIterator<Item = OsString>) -> Result<Launch, ProfileError> {
    craft_nightly::prepare_launch(build_flavor::COMPILED, &spec(), args, &StartupOptions::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_nightly::{BuildFlavor, NIGHTLY_V1_CONTRACT, canonical_profile_root, launch_arguments, parse_startup, validate_and_prepare_root};
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    fn absolute() -> &'static str {
        if cfg!(windows) { r"C:\NightlyData\profiles\orion-studio" } else { "/nightly-data/profiles/orion-studio" }
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let base = std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
            loop {
                let candidate = base.join(format!("{prefix}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
                match std::fs::create_dir(&candidate) {
                    Ok(()) => return Self(candidate),
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("cannot create temp dir: {error}"),
                }
            }
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn orion_spec_preserves_stable_fences_and_folder_entries() {
        let spec = spec();
        assert_eq!(spec.app_id, "orion-studio");
        assert_eq!(spec.display_name, "Orion-Studio");
        assert_eq!(spec.stable_dir_names, &["orion-studio", "Orion-Studio"]);
        assert_eq!(spec.stable_package_id, "io.github.declic29.orion-studio");
        assert_eq!(spec.nightly_package_id, "io.github.declic29.orion-studio.nightly");
        assert_eq!(spec.profile_root_env, None);
        assert_eq!(spec.forbidden_env_vars, &["ORION_CONFIG_DIR"]);
        assert_eq!(spec.portable_markers, &["portable.txt"]);
        assert_eq!(spec.folder_only_entries, &["Autosave", "Presets", "Templates", "logs"]);
    }

    #[test]
    fn direct_nightly_launch_self_isolates_into_canonical_profile_root() {
        let spec = spec();
        let expected_root = canonical_profile_root("orion-studio").unwrap();
        let argv = args(&["--demo", "song.scraft"]);
        let launch = parse_startup(BuildFlavor::NightlyV1, &spec, argv.clone(), &StartupOptions::new()).unwrap();
        assert_eq!(launch.profile, Profile::NightlyV1(expected_root));
        assert_eq!(launch.passthrough_args, argv);
        assert!(launch.leading_flags.is_empty());
    }

    #[test]
    fn explicit_launcher_invocation_round_trips_and_preserves_file_arguments() {
        let spec = spec();
        let root = PathBuf::from(absolute());
        let user_args = args(&["--profile-root", "session with spaces.scraft"]);
        let argv = launch_arguments(&root, &user_args);
        let launch = parse_startup(BuildFlavor::NightlyV1, &spec, argv, &StartupOptions::new()).unwrap();
        assert_eq!(launch.profile, Profile::NightlyV1(root));
        assert_eq!(launch.passthrough_args, user_args);
    }

    #[test]
    fn stable_build_keeps_arguments_and_refuses_nightly_flags() {
        let spec = spec();
        for argv in [args(&[]), args(&["--demo", "a.scraft"]), args(&["--", "--launch-profile", "file.scraft"])] {
            let launch = parse_startup(BuildFlavor::Stable, &spec, argv.clone(), &StartupOptions::new()).unwrap();
            assert_eq!(launch.profile, Profile::Stable);
            assert_eq!(launch.passthrough_args, argv);
        }
        let nightly = launch_arguments(Path::new(absolute()), &[]);
        assert!(matches!(parse_startup(BuildFlavor::Stable, &spec, nightly, &StartupOptions::new()), Err(ProfileError::NightlyFlagsInStableBuild)));
    }

    #[test]
    fn version_queries_are_recognized_for_plain_and_launcher_invocations() {
        let spec = spec();
        for flag in ["--version", "-V"] {
            let plain = parse_startup(BuildFlavor::NightlyV1, &spec, args(&[flag]), &StartupOptions::new()).unwrap();
            assert!(plain.is_version_query());

            for header in [
                ["--launch-profile", NIGHTLY_V1_CONTRACT, "--profile-root", absolute()],
                ["--profile-root", absolute(), "--launch-profile", NIGHTLY_V1_CONTRACT],
            ] {
                let mut query = args(&header);
                query.push(flag.into());
                assert!(parse_startup(BuildFlavor::NightlyV1, &spec, query.clone(), &StartupOptions::new()).unwrap().is_version_query());
                query.push("recording with spaces.wav".into());
                let launch = parse_startup(BuildFlavor::NightlyV1, &spec, query, &StartupOptions::new()).unwrap();
                assert!(!launch.is_version_query());
                assert_eq!(launch.passthrough_args, args(&[flag, "recording with spaces.wav"]));
            }
        }
    }

    #[test]
    fn nightly_profile_reopens_with_saved_state_and_enforces_folder_only_entries() {
        let dir = TempDir::new("orion-nightly-reopen");
        let root = dir.path().join("profile");
        let spec = spec();

        let prepared = validate_and_prepare_root(&root, &spec).unwrap();
        assert_eq!(prepared, root);

        for file in ["ui.json", "nightly-session.lock", "nightly-session.json"] {
            std::fs::write(prepared.join(file), b"saved profile data").unwrap();
        }
        for folder in FOLDER_ONLY_ENTRIES {
            std::fs::create_dir(prepared.join(folder)).unwrap();
        }
        assert_eq!(validate_and_prepare_root(&root, &spec).unwrap(), prepared);

        for file in ["ui.json", "nightly-session.lock", "nightly-session.json"] {
            assert_eq!(std::fs::read(prepared.join(file)).unwrap(), b"saved profile data", "{file} remains intact after reopen");
        }
        for folder in FOLDER_ONLY_ENTRIES {
            let path = prepared.join(folder);
            std::fs::remove_dir(&path).unwrap();
            std::fs::write(&path, b"not a directory").unwrap();
            assert!(
                matches!(validate_and_prepare_root(&root, &spec), Err(ProfileError::ExpectedDirectoryEntry(_))),
                "{folder} must remain a directory"
            );
            std::fs::remove_file(&path).unwrap();
            std::fs::create_dir(&path).unwrap();
        }
    }

    #[test]
    fn extra_forbidden_roots_fence_orion_install_locations() {
        let dir = TempDir::new("orion-extra-fence");
        let custom_forbidden = dir.path().join("forbidden-install");
        let mut spec = spec();
        spec.extra_forbidden_roots.push(custom_forbidden.clone());
        assert!(matches!(validate_and_prepare_root(&custom_forbidden.join("nightly"), &spec), Err(ProfileError::ForbiddenRootOverlap { .. })));
    }

    #[test]
    fn platform_extra_forbidden_roots_include_expected_paths() {
        let home = if cfg!(windows) { r"C:\Users\tester" } else { "/Users/tester" };
        let local = if cfg!(windows) { r"C:\Users\tester\AppData\Local" } else { "/unused" };
        let program_files = if cfg!(windows) { r"C:\Program Files" } else { "/unused" };
        let spec = spec_with(|key| match key {
            "HOME" | "USERPROFILE" => Some(OsString::from(home)),
            "LOCALAPPDATA" => Some(OsString::from(local)),
            "ProgramFiles" => Some(OsString::from(program_files)),
            _ => None,
        });
        #[cfg(target_os = "windows")]
        {
            assert!(spec.extra_forbidden_roots.contains(&PathBuf::from(local).join("Programs").join("ArtCraft").join("Orion-Studio")));
            assert!(spec.extra_forbidden_roots.contains(&PathBuf::from(program_files).join("ArtCraft").join("Orion-Studio")));
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            assert!(spec.extra_forbidden_roots.contains(&PathBuf::from("/opt/orion-studio")));
            assert!(spec.extra_forbidden_roots.contains(&PathBuf::from(home).join(".var/app/io.github.declic29.orion-studio")));
        }
        #[cfg(target_os = "macos")]
        {
            assert!(spec.extra_forbidden_roots.contains(&PathBuf::from("/Applications/Orion-Studio.app")));
            assert!(spec.extra_forbidden_roots.contains(&PathBuf::from(home).join("Library/Preferences/io.github.declic29.orion-studio.plist")));
        }
        let _ = (home, local, program_files, &spec);
    }
}
