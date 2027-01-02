//! SoundCraft's CLAP plugin host.
//!
//! Scans the standard CLAP folders (plus `CLAP_PATH`), in helper processes when the app turns that
//! on (`isolated`), loads the `.clap` binaries of inserted plugins in-process and exposes each
//! plugin as a [`soundcraft_dsp::Plugin`], so the mix engine treats third-party plugins exactly
//! like the built-in ones. Plugin ids are `clap:<CLAP plugin id>`; parameter ids
//! are the CLAP param ids as decimal strings, with their human names in [`PluginInfo::params`].
//!
//! This is SoundCraft's single isolated `unsafe` crate: `unsafe` is
//! denied crate-wide and allowed only in the private `ffi` module. The public API is safe, returns
//! `Result`/`Option` and never panics. Limits of in-process hosting: an inserted plugin that itself
//! crashes (segfault) takes the process down with it, and without helper processes so does a plugin
//! that crashes while it is scanned; we cannot sandbox native code.
//!
//! `PluginInfo` must be `&'static`: the registry leaks exactly one `PluginInfo` (with its param
//! table) per plugin *type* the first time that type is instantiated, and caches it. The leak is
//! bounded by the number of distinct installed plugins actually used. Loaded binaries likewise
//! stay mapped for the life of the process.
//!
//! On `wasm32` the crate compiles to stubs: scans are empty and nothing can be created.
//!
//! Plugin state (`clap.state`) round-trips through [`Plugin::save_state`] /
//! [`Plugin::load_state`] as an opaque blob. Plugin editors (`clap.gui`) open as the plugin's own
//! floating window ([`Plugin::open_editor`], or [`Plugin::editor`] for a handle usable on the main
//! thread while the instance processes on the audio thread). Plugins that offer only an embedded
//! editor get a host window of SoundCraft's on macOS (an `NSWindow` whose content view is the
//! Cocoa parent; no `set_scale`, Cocoa uses logical pixels), Windows and X11 (Linux, BSDs). It is
//! resized on `request_resize` and closed by its title bar; on macOS and Windows, when the plugin
//! `can_resize` the window can be resized, and user resizes are shaped by `adjust_size` and
//! applied with `set_size`, the window going back to the last size when the plugin refuses one.
//! Where no host window can be opened, SoundCraft's generic parameter editor still works. On X11 the host also offers
//! `clap.timer-support` and `clap.posix-fd-support`, serviced by the editor's `idle`, since X11
//! editors have no event loop of their own.
//! Parameter changes made in the plugin's GUI arrive as output events while the plugin processes
//! and are reported by the editor's `idle`.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod scan;

#[cfg(not(target_arch = "wasm32"))]
#[allow(unsafe_code)]
mod ffi;
#[cfg(not(target_arch = "wasm32"))]
pub mod isolated;
#[cfg(not(target_arch = "wasm32"))]
mod load_error;
#[cfg(not(target_arch = "wasm32"))]
mod plugin;
#[cfg(not(target_arch = "wasm32"))]
mod registry;

#[cfg(not(target_arch = "wasm32"))]
pub use plugin::ClapPlugin;

use soundcraft_dsp::{Category, Plugin, PluginInfo};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;

/// Prefix of every hosted-CLAP plugin id.
pub const ID_PREFIX: &str = "clap:";

/// The format's name in plugin activity notes.
pub const FORMAT: &str = "CLAP";

/// The CLAP plugin id inside a `clap:<id>` SoundCraft id (`None` for other ids or an empty id).
pub fn parse_id(id: &str) -> Option<&str> {
    id.strip_prefix(ID_PREFIX).filter(|s| !s.is_empty() && !s.contains('\0'))
}

/// One plugin found by a scan.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClapDescriptor {
    /// SoundCraft id: `clap:<plugin_id>`.
    pub id: String,
    /// The CLAP plugin id (reverse-DNS, e.g. `com.vendor.reverb`).
    pub plugin_id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub description: String,
    pub features: Vec<String>,
    pub category: Category,
    pub is_instrument: bool,
    /// The `.clap` file or bundle it lives in.
    pub path: PathBuf,
}

/// Why a CLAP operation failed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ClapError {
    #[error("cannot load CLAP plugin {0}: {1}")]
    Load(String, String),
    #[error("no CLAP plugin `{0}`")]
    NotFound(String),
    #[error("cannot create CLAP plugin `{0}`: {1}")]
    Instantiate(String, String),
    #[error("CLAP plugin `{0}` is still being tried in a separate process, before its first use")]
    Trying(String),
    #[error("CLAP processing: {0}")]
    Process(String),
    #[error("CLAP plugins are not supported on this platform")]
    Unsupported,
}

#[cfg(not(target_arch = "wasm32"))]
mod api {
    use super::{ClapDescriptor, ClapError, Path, PathBuf, Plugin, PluginInfo, Receiver, ScanRead, ScanState, registry};

    pub fn cached() -> Option<Vec<ClapDescriptor>> {
        registry::cached()
    }
    pub fn published_version() -> u64 {
        registry::published_version()
    }
    pub fn scan() -> Vec<ClapDescriptor> {
        registry::scan()
    }
    pub fn rescan() -> Vec<ClapDescriptor> {
        registry::rescan()
    }
    pub fn scan_new() -> Vec<ClapDescriptor> {
        registry::scan_new()
    }
    pub fn scan_reporting(all: bool) -> ScanRead {
        registry::scan_reporting(all)
    }
    pub fn rescan_file(path: &Path) -> Result<usize, ClapError> {
        registry::rescan_file(path)
    }
    pub fn set_search_dirs(dirs: Vec<PathBuf>) {
        registry::set_search_dirs(dirs);
    }
    pub fn forget_unsearched() {
        registry::forget_unsearched();
    }
    pub fn set_user_path_check(check: fn(&Path) -> bool) {
        registry::set_user_path_check(check);
    }
    pub fn search_dirs() -> (Vec<PathBuf>, Vec<PathBuf>) {
        registry::search_dirs()
    }
    pub fn scan_failures() -> Vec<(PathBuf, String)> {
        registry::scan_failures()
    }
    pub fn scan_in_background() -> ScanState {
        registry::scan_in_background()
    }
    pub fn scan_reporting_in_background(all: bool) -> Option<Receiver<ScanRead>> {
        registry::scan_reporting_in_background(all)
    }
    pub fn rescan_file_in_background(path: PathBuf) -> Option<Receiver<Result<usize, ClapError>>> {
        registry::rescan_file_in_background(path)
    }
    pub fn scan_running() -> bool {
        registry::scan_running()
    }
    pub fn scans_in_process() -> bool {
        !crate::isolated::enabled()
    }
    pub fn scan_progress() -> Option<(usize, usize)> {
        registry::scan_progress()
    }
    pub fn is_scanned() -> bool {
        registry::is_scanned()
    }
    pub fn add_search_dir(dir: &Path) -> usize {
        registry::add_search_dir(dir)
    }
    pub fn set_system_folders(on: bool) {
        registry::set_system_folders(on);
    }
    pub fn scan_paths(dirs: &[PathBuf]) -> Vec<ClapDescriptor> {
        registry::scan_paths(dirs)
    }
    pub fn load_bundle(path: &Path) -> Result<Vec<ClapDescriptor>, ClapError> {
        registry::load_bundle(path)
    }
    pub fn instantiate(id: &str) -> Result<Box<dyn Plugin>, ClapError> {
        registry::instantiate(id)
    }
    pub fn plugin_info(id: &str) -> Option<&'static PluginInfo> {
        registry::plugin_info(id)
    }
    pub fn held_name(id: &str) -> Option<String> {
        registry::held_name(id)
    }
    pub fn mono_to_stereo(id: &str) -> bool {
        registry::mono_to_stereo(id)
    }
    pub fn failure_reason(id: &str) -> Option<String> {
        registry::failure_reason(id)
    }
    pub fn trying(id: &str) -> bool {
        crate::isolated::trying(id)
    }
    pub fn tries() -> (usize, u64) {
        crate::isolated::tries()
    }
    pub fn set_waiting(on: bool) -> bool {
        crate::isolated::set_waiting(on)
    }
    pub fn release_dropped() {
        crate::ffi::release_dropped();
    }
    pub fn shutdown() {
        crate::isolated::stop_helpers();
        crate::ffi::release_dropped();
    }
}

#[cfg(target_arch = "wasm32")]
mod api {
    use super::{ClapDescriptor, ClapError, Path, PathBuf, Plugin, PluginInfo, Receiver, ScanRead, ScanState};

    pub fn cached() -> Option<Vec<ClapDescriptor>> {
        Some(Vec::new())
    }
    pub fn published_version() -> u64 {
        0
    }
    pub fn scan() -> Vec<ClapDescriptor> {
        Vec::new()
    }
    pub fn rescan() -> Vec<ClapDescriptor> {
        Vec::new()
    }
    pub fn scan_new() -> Vec<ClapDescriptor> {
        Vec::new()
    }
    pub fn scan_reporting(_all: bool) -> ScanRead {
        ScanRead::default()
    }
    pub fn rescan_file(_path: &Path) -> Result<usize, ClapError> {
        Err(ClapError::Unsupported)
    }
    pub fn set_search_dirs(_dirs: Vec<PathBuf>) {}
    pub fn forget_unsearched() {}
    pub fn set_user_path_check(_check: fn(&Path) -> bool) {}
    pub fn search_dirs() -> (Vec<PathBuf>, Vec<PathBuf>) {
        (Vec::new(), Vec::new())
    }
    pub fn scan_failures() -> Vec<(PathBuf, String)> {
        Vec::new()
    }
    pub fn scan_in_background() -> ScanState {
        ScanState::Ready(Vec::new())
    }
    pub fn scan_reporting_in_background(_all: bool) -> Option<Receiver<ScanRead>> {
        None
    }
    pub fn rescan_file_in_background(_path: PathBuf) -> Option<Receiver<Result<usize, ClapError>>> {
        None
    }
    pub fn scan_running() -> bool {
        false
    }
    pub fn scans_in_process() -> bool {
        false
    }
    pub fn scan_progress() -> Option<(usize, usize)> {
        None
    }
    pub fn is_scanned() -> bool {
        true
    }
    pub fn add_search_dir(_dir: &Path) -> usize {
        0
    }
    pub fn set_system_folders(_on: bool) {}
    pub fn scan_paths(_dirs: &[PathBuf]) -> Vec<ClapDescriptor> {
        Vec::new()
    }
    pub fn load_bundle(_path: &Path) -> Result<Vec<ClapDescriptor>, ClapError> {
        Err(ClapError::Unsupported)
    }
    pub fn instantiate(_id: &str) -> Result<Box<dyn Plugin>, ClapError> {
        Err(ClapError::Unsupported)
    }
    pub fn plugin_info(_id: &str) -> Option<&'static PluginInfo> {
        None
    }
    pub fn held_name(_id: &str) -> Option<String> {
        None
    }
    pub fn mono_to_stereo(_id: &str) -> bool {
        false
    }
    pub fn failure_reason(_id: &str) -> Option<String> {
        None
    }
    pub fn trying(_id: &str) -> bool {
        false
    }
    pub fn tries() -> (usize, u64) {
        (0, 0)
    }
    pub fn set_waiting(_on: bool) -> bool {
        true
    }
    pub fn release_dropped() {}
    pub fn shutdown() {}
}

/// Every plugin in the standard CLAP folders, `CLAP_PATH` and folders added with
/// [`add_search_dir`] or [`set_search_dirs`]. Scanned on first call (loads each binary's entry, but creates no plugin
/// instances), then cached in memory.
pub fn scan() -> Vec<ClapDescriptor> {
    api::scan()
}

/// Forgets the cached scan (and remembered failures) and scans again.
pub fn rescan() -> Vec<ClapDescriptor> {
    api::rescan()
}

/// Scans for new and changed plugin files only: a file already read whose modified time hasn't changed is not read
/// again. The first scan reads everything.
pub fn scan_new() -> Vec<ClapDescriptor> {
    api::scan_new()
}

/// [`scan_new`], or with `all` [`rescan`], saying what it took in (how many files, and the plugins they hold) rather
/// than listing the whole catalog.
pub fn scan_reporting(all: bool) -> ScanRead {
    api::scan_reporting(all)
}

/// What a scan took in: the plugin files it read or the helpers' cache answered for, how many plugins they hold and
/// how many of them couldn't be loaded. A file kept from an earlier scan, unchanged, isn't counted (nor is a failure
/// kept with it).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScanRead {
    pub files: usize,
    pub plugins: usize,
    /// How many of those files couldn't be loaded.
    pub failures: usize,
}

/// Reads one plugin file again, whatever its modified time, unless it changed while its code is loaded (then it isn't
/// read, and the error says a restart is needed): how many plugins it holds, or why it failed.
pub fn rescan_file(path: &Path) -> Result<usize, ClapError> {
    api::rescan_file(path)
}

/// Sets the folders searched on top of the standard ones (those [`add_search_dir`] added stay). Nothing is scanned
/// here: the next scan reads new folders, and drops the plugins found only in removed ones ([`forget_unsearched`] drops
/// them at once).
pub fn set_search_dirs(dirs: Vec<PathBuf>) {
    api::set_search_dirs(dirs);
}

/// Drops the plugins (and failures) found in folders no longer searched, reading and loading nothing: a removed
/// folder's plugins leave the list without a scan. Waits for a scan that is reading.
pub fn forget_unsearched() {
    api::forget_unsearched();
}

/// Sets the check a scan applies to the user's folders ([`set_search_dirs`]) and to each plugin file in them, on the
/// thread that scans: one it refuses is neither walked nor loaded (what an earlier scan found there is kept as it
/// was). The standard folders and [`add_search_dir`]'s are not checked. Set once; later calls change nothing.
pub fn set_user_path_check(check: fn(&Path) -> bool) {
    api::set_user_path_check(check);
}

/// The standard folders searched, and the added ones.
pub fn search_dirs() -> (Vec<PathBuf>, Vec<PathBuf>) {
    api::search_dirs()
}

/// The files the scans couldn't load, with the reason, sorted by path.
pub fn scan_failures() -> Vec<(PathBuf, String)> {
    api::scan_failures()
}

/// Where [`scan_in_background`] got to.
#[derive(Debug, Clone, PartialEq)]
pub enum ScanState {
    /// The scan is done: every plugin found.
    Ready(Vec<ClapDescriptor>),
    /// Still scanning: `done` of `total` files so far (`total` is 0 until the files are listed).
    Scanning { done: usize, total: usize },
}

/// For the UI thread: the plugins if the scan is done, otherwise how far it got, never waiting
/// on a plugin. With helper processes ([`isolated::enable`]) the first call starts the scan on a
/// background thread; without them it scans here, like [`scan`].
pub fn scan_in_background() -> ScanState {
    api::scan_in_background()
}

/// Starts [`scan_reporting`] on the background thread [`scan_in_background`] uses, so a list that exists already takes
/// in the new and changed files (or, with `all`, every file again) without the caller waiting; the old list stays in use
/// until then. The receiver gets what the scan read once its list is published, or hangs up if the scan ended without
/// one; [`scan_progress`] says how far it got. `None`, with nothing started, where [`scans_in_process`].
pub fn scan_reporting_in_background(all: bool) -> Option<Receiver<ScanRead>> {
    api::scan_reporting_in_background(all)
}

/// Starts [`rescan_file`] on that same thread: the receiver gets its answer. `None`, with nothing started, where
/// [`scans_in_process`].
pub fn rescan_file_in_background(path: PathBuf) -> Option<Receiver<Result<usize, ClapError>>> {
    api::rescan_file_in_background(path)
}

/// A scan is running, or started on the background thread and not finished. False again once
/// the scan stored its list, and also when it ended without one, so a caller waiting for the
/// list can stop waiting.
pub fn scan_running() -> bool {
    api::scan_running()
}

/// Scans load plugins in this process: [`isolated::enable`] was not called, so
/// [`scan_in_background`] scans on the calling thread and returns only once every plugin has
/// loaded. A UI should say so before it starts one, because its window stops drawing meanwhile.
pub fn scans_in_process() -> bool {
    api::scans_in_process()
}

/// How far a scan that is already running got, as `(done, total)`. `None` when none is running.
/// Unlike [`scan_in_background`], this never starts a scan.
pub fn scan_progress() -> Option<(usize, usize)> {
    api::scan_progress()
}

/// Whether a scan has stored its list. Copies nothing and never starts a scan, unlike [`cached`].
pub fn is_scanned() -> bool {
    api::is_scanned()
}

/// Adds a folder to the search path and returns how many plugins the files read hold (a file that changed while its
/// code is loaded isn't read again, and isn't counted). A cached scan takes the folder's plugins now; with none
/// cached, every root is scanned now, this folder's files kept as just read.
pub fn add_search_dir(dir: &Path) -> usize {
    api::add_search_dir(dir)
}

/// Whether scans read the machine's standard plugin folders (on by default). A test harness
/// turns them off, so tests load only fixtures and the `..._PATH` folders, never the installed
/// plugins; changing it forgets the cached scan.
pub fn set_system_folders(on: bool) {
    api::set_system_folders(on);
}

/// Scans the given folders without touching the cache.
pub fn scan_paths(dirs: &[PathBuf]) -> Vec<ClapDescriptor> {
    api::scan_paths(dirs)
}

/// The plugins of the last scan, without scanning: `None` until something has scanned.
pub fn cached() -> Option<Vec<ClapDescriptor>> {
    api::cached()
}

/// How many times the list of the last scan was replaced: a window that shows the catalog compares two of these to see
/// that a scan, run from anywhere (a menu's background scan, a script's rescan), published again, whatever it found.
pub fn published_version() -> u64 {
    api::published_version()
}

/// The plugins in one `.clap` file or bundle.
pub fn load_bundle(path: &Path) -> Result<Vec<ClapDescriptor>, ClapError> {
    api::load_bundle(path)
}

/// Creates a plugin by `clap:<id>`, prepared for 48 kHz stereo with 1024-frame blocks (like
/// `soundcraft_dsp::create`), with the reason when it fails.
pub fn instantiate(id: &str) -> Result<Box<dyn Plugin>, ClapError> {
    api::instantiate(id)
}

/// Creates a plugin by `clap:<id>`; `None` if unknown or it fails to load.
pub fn create(id: &str) -> Option<Box<dyn Plugin>> {
    parse_id(id)?;
    match api::instantiate(id) {
        Ok(p) => Some(p),
        Err(ClapError::Trying(_)) => None,
        Err(e) => {
            log::warn!("{e}");
            None
        }
    }
}

/// The description of a `clap:<id>` plugin. The first call for a type instantiates it once to
/// read its parameters; the result is cached (and leaked, see the crate docs).
pub fn plugin_info(id: &str) -> Option<&'static PluginInfo> {
    api::plugin_info(id)
}

/// The name of this plugin while it is kept switched off because an earlier run ended inside it
/// (`soundcraft_dsp::plugin_activity::hold`).
pub fn held_name(id: &str) -> Option<String> {
    api::held_name(id)
}

/// Whether a `clap:<id>` plugin turns a mono input into a stereo output. Learned with its
/// [`plugin_info`]; false for one that can't be loaded.
pub fn mono_to_stereo(id: &str) -> bool {
    api::mono_to_stereo(id)
}

/// Why [`plugin_info`] has nothing for `id`, a listed plugin that was tried and failed to start (or that crashed the
/// helper process it was tried in). `None` when it wasn't tried or isn't known.
pub fn failure_reason(id: &str) -> Option<String> {
    api::failure_reason(id)
}

/// Whether plugin `id` is being tried in a separate process now, before its first use here.
pub fn trying(id: &str) -> bool {
    api::trying(id)
}

/// How many plugins are being tried now, and how many tries ended since the program started.
pub fn tries() -> (usize, u64) {
    api::tries()
}

/// Whether this thread waits for a plugin that is being tried (`true` until told otherwise); returns what it was. With
/// `false`, [`plugin_info`] and [`create`] start the try and have nothing for that plugin until it ends.
pub fn set_waiting(on: bool) -> bool {
    api::set_waiting(on)
}

/// For the app's exit: stops the scan helper processes that are running and starts no more, so a
/// plugin stuck while loading cannot outlive the app (the helpers' time limit runs only in the app
/// that started them). The scans that were using them end with their files unread, which the
/// next launch reads again. Call it once, when the app quits; there is no way back.
pub fn shutdown() {
    api::shutdown();
}

/// Lets go of the plugins that were dropped on another thread than the main thread that made them:
/// CLAP wants that done there, so they wait for this. Call it on the main thread now and then (a
/// no-op elsewhere); making a plugin there and [`shutdown`] do it too.
pub fn release_dropped() {
    api::release_dropped();
}

/// Whether this thread may ask a CLAP plugin to turn text into a value. The plugin's parser is
/// main-thread only (`clap.params` `text_to_value`), so elsewhere the answer is always "no value".
pub fn param_text_on_this_thread() -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        ffi::on_main_thread()
    }
    #[cfg(target_arch = "wasm32")]
    {
        true
    }
}

// Scans release the registry while walking folders and reading files. Keep other tests out of
// the same registry until the scan and any restoration of its previous contents are complete.
#[cfg(test)]
fn registry_test_guard() -> std::sync::MutexGuard<'static, ()> {
    static TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());
    TEST.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_parse() {
        assert_eq!(parse_id("clap:com.u-he.diva"), Some("com.u-he.diva"));
        assert_eq!(parse_id("clap:"), None);
        assert_eq!(parse_id("eq_7band"), None);
        assert_eq!(parse_id("CLAP:x"), None);
        assert_eq!(parse_id("clap:a\0b"), None);
    }

    #[test]
    fn non_clap_ids_are_rejected_without_scanning() {
        assert!(create("eq_7band").is_none());
        assert!(plugin_info("reverb").is_none());
    }

    /// A new directory that this test alone created, readable only by its user on Unix. Creation
    /// fails if the path already exists: the test then loads native libraries from it, so it must
    /// never reuse a directory someone else could have put a library in. It lives next to the test
    /// binary (in the build directory), not under the temp dir: `TMPDIR`/`TEMP` can name a shared
    /// directory without a sticky bit or with inheritable write access, where another user could
    /// rename or populate it. Anyone who can write to the build directory can already replace the
    /// test binary itself, so this parent adds no new trust.
    fn fresh_private_dir(prefix: &str) -> std::path::PathBuf {
        let exe = std::env::current_exe().expect("test binary path");
        let parent = exe.parent().expect("test binary has a parent directory");
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_nanos());
        let d = parent.join(format!("{prefix}-{}-{nanos}", std::process::id()));
        #[cfg(unix)]
        let builder = {
            let mut b = std::fs::DirBuilder::new();
            std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
            b
        };
        #[cfg(not(unix))]
        let builder = std::fs::DirBuilder::new();
        builder.create(&d).unwrap_or_else(|e| panic!("cannot create a fresh test directory {}: {e}", d.display()));
        d
    }

    #[test]
    fn garbage_files_are_errors_not_crashes() {
        // The unknown ids below are looked up by a scan: of the test folders only.
        set_system_folders(false);
        let d = fresh_private_dir("soundcraft-clap-garbage");
        std::fs::create_dir_all(d.join("Bundle.clap/Contents/MacOS")).unwrap();
        std::fs::write(d.join("garbage.clap"), b"\x7fELF this is not a plugin \x00\x01\x02").unwrap();
        std::fs::write(d.join("empty.clap"), b"").unwrap();
        std::fs::write(d.join("Bundle.clap/Contents/MacOS/Bundle"), [0xcf, 0xfa, 0xed, 0xfe, 1, 2, 3]).unwrap();
        for f in ["garbage.clap", "empty.clap", "Bundle.clap", "missing.clap"] {
            assert!(load_bundle(&d.join(f)).is_err(), "{f}");
        }
        assert!(scan_paths(std::slice::from_ref(&d)).is_empty());
        let _guard = registry_test_guard();
        assert!(create("clap:does.not.exist").is_none());
        assert!(plugin_info("clap:does.not.exist").is_none());
        assert!(instantiate("clap:does.not.exist").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A binary the system refuses to load reports the system's reason (missing library, wrong
    /// glibc, not an ELF file), not just "dlopen failed".
    #[test]
    fn a_binary_that_does_not_load_says_why() {
        let d = fresh_private_dir("soundcraft-clap-reason");
        let f = d.join("garbage.clap");
        std::fs::write(&f, b"\x7fELF this is not a plugin \x00\x01\x02").unwrap();
        let msg = load_bundle(&f).err().map(|e| e.to_string()).unwrap_or_default();
        let reason = msg.split_once("failed: ").map_or("", |(_, r)| r.trim());
        assert!(!reason.is_empty(), "no reason in: {msg}");
        if cfg!(windows) {
            assert!(msg.contains("is damaged"), "nothing on what is wrong: {msg}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
