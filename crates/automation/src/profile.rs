//! SoundCraft's settings folder, found the same way by the desktop app and by `soundcraft-cli mcp`:
//! the CLI reads the agent settings and the connection file the app keeps there
//! ([`crate::agents`]). A validated Nightly profile, which only the app knows about, comes first
//! in the app (`apps/soundcraft/src/config.rs`); the CLI serves the Stable app.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Portable mode (#268): this file beside the executable keeps settings, autosaves, presets and
/// logs in [`PORTABLE_DATA_DIR`] next to it instead of the user profile.
pub const PORTABLE_MARKER: &str = "portable.txt";
pub const PORTABLE_DATA_DIR: &str = "OrionStudioData";
/// The variable that overrides the settings folder.
pub const CONFIG_DIR_VAR: &str = "SOUNDCRAFT_CONFIG_DIR";

/// The platform whose default settings folder applies.
#[derive(Clone, Copy, Debug)]
pub enum Platform {
    Mac,
    Windows,
    Other,
}

impl Platform {
    /// The platform this binary was built for.
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Platform::Mac
        } else if cfg!(windows) {
            Platform::Windows
        } else {
            Platform::Other
        }
    }
}

/// The Stable settings folder from the process environment, beside this executable: what
/// `soundcraft-cli mcp` reads the app's agent settings and connection file from.
pub fn config_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    config_dir_with(Platform::current(), |name| std::env::var_os(name), exe.as_deref().and_then(Path::parent))
}

/// The Stable settings folder, resolved from the variable lookup `env`. A nonempty
/// `$SOUNDCRAFT_CONFIG_DIR` overrides the platform default and is the complete directory; no
/// application-name suffix is appended. An explicitly empty value means no settings folder instead
/// of a fallback to a personal profile (the documented exception to RFC-0012 rule 1.7). Otherwise
/// `portable.txt` beside the executable (in `exe_dir`) selects `<exe dir>/OrionStudioData`, when
/// that folder can be written (a read-only medium falls back to the platform default).
pub fn config_dir_with(platform: Platform, env: impl Fn(&str) -> Option<OsString>, exe_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = env(CONFIG_DIR_VAR) {
        return (!dir.is_empty()).then(|| PathBuf::from(dir));
    }
    if let Some(exe_dir) = exe_dir.filter(|d| d.join(PORTABLE_MARKER).is_file()) {
        let data = exe_dir.join(PORTABLE_DATA_DIR);
        match writable(&data) {
            Ok(()) => return Some(data),
            Err(e) => log::warn!("portable mode: {} can't be written ({e}); using the user profile instead", data.display()),
        }
    }
    match platform {
        Platform::Mac => env("HOME").map(|h| PathBuf::from(h).join("Library/Application Support/Orion-Studio")),
        Platform::Windows => env("APPDATA").map(|a| PathBuf::from(a).join("Orion-Studio")),
        Platform::Other => env("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".config")))
            .map(|c| c.join("orion-studio")),
    }
}

/// Create `dir` if needed and prove a file can be written in it. The Nightly profile validator
/// injects this same exclusive probe.
///
/// The probe never replaces an existing entry: `create_new` cannot truncate one, and a name that is
/// already taken (an interrupted run, or a file someone else made) is left untouched while the next
/// name is tried. Only a file this call created is removed again.
pub fn writable(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for attempt in 0..8u32 {
        let probe = dir.join(format!(".write-test-{}-{attempt}", std::process::id()));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&probe) {
            Ok(file) => {
                drop(file);
                return std::fs::remove_file(probe);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "no free write-probe name"))
}
