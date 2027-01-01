//! SoundCraft's VST3 plugin host.
//!
//! Scans the standard VST3 folders (plus `VST3_PATH`), in helper processes when the app turns that
//! on (`isolated`), loads the `.vst3` bundles of inserted plugins in-process and exposes each
//! "Audio Module Class" as a [`soundcraft_dsp::Plugin`], so the mix engine treats third-party
//! plugins exactly like the built-in ones. Plugin ids are `vst3:<class id hex>` (32
//! upper-case hex digits of the component's class id); parameter ids are VST3 `ParamID`s as
//! decimal strings, with titles, units and plain ranges from the edit controller in
//! [`PluginInfo::params`]. Values are plain (display) values; the host converts to and from the
//! VST3 normalized 0..1 values. Stepped parameters become toggles or choices.
//!
//! Like `soundcraft-clap-host`, this is an isolated `unsafe` crate:
//! `unsafe` is denied crate-wide and allowed only in the private `ffi` module. The public API is
//! safe, returns `Result`/`Option` and never panics. Limits of in-process hosting: an inserted plugin
//! that itself crashes (segfault) takes the process down with it, and without helper processes so
//! does a plugin that crashes while it is scanned; we cannot sandbox native code.
//!
//! `PluginInfo` must be `&'static`: the registry leaks exactly one `PluginInfo` (with its param
//! table) per plugin *type* the first time that type is instantiated, and caches it. The leak is
//! bounded by the number of distinct installed plugins actually used. Loaded binaries likewise
//! stay mapped for the life of the process (module exit functions are never called).
//!
//! On `wasm32` the crate compiles to stubs: scans are empty and nothing can be created.
//!
//! Plugin state: [`Plugin::save_state`] stores the component state and the controller state in
//! one blob (`SCV3` + length-prefixed parts); [`Plugin::load_state`] restores both (a bare
//! component state is accepted too) and re-reads the parameter values.
//!
//! Plugin editors (`IPlugView`): on macOS the view is attached to the content `NSView` of a host
//! `NSWindow` (titled and closable, floating above the app, resized on `IPlugFrame::resizeView`);
//! on Windows it is attached to a host `HWND` owned by the app's window (no taskbar button,
//! closing it hides it until the link tears it down); on Linux and the BSDs it is embedded into
//! an X11 window of ours (`kPlatformTypeX11EmbedWindowID`, through XWayland on Wayland desktops),
//! and the frame is also the view's `Linux::IRunLoop`, whose descriptors and timers the handle's
//! `idle` services. On Linux a view that supports VST3 3.8's `kPlatformTypeWaylandSurfaceID`
//! may instead put its editor under the surface of a Wayland window of ours (the host context is
//! its `IWaylandHost`, the frame its `IWaylandFrame`): always when it supports nothing else, and
//! first when the compositor draws title bars; a view that fails to attach there is tried on X11
//! with a fresh view, and one whose window the compositor gives no title bar after all is tried
//! on X11 too. On macOS and Windows, when the view `canResize`, the window gets a resize handle:
//! user resizes are constrained live by `checkSizeConstraint` (the window delegate's
//! `windowWillResize:toSize:` / `WM_SIZING`) and applied with `onSize` once the window has its
//! new size (`windowDidResize:` / `WM_SIZE`); the zoom button zooms to a constrained size. Window
//! notifications caused by the host's own resizes (a plugin's `resizeView`, or snapping the
//! window to a constrained size) are not negotiated again, and `resizeView` is accepted only
//! from the attached view and refused (`kResultFalse`) while another one is in progress, so
//! neither side can make resizes recurse. X11 and Wayland windows keep the plugin's size. Content
//! scaling (`IPlugViewContentScaleSupport`) is not hosted yet.
//! [`Plugin::open_editor`] opens it directly; [`Plugin::editor`] returns a handle usable on the
//! registered UI thread while the instance processes on the audio thread (VST3's own threading
//! model: the controller and its views live on the UI thread). Parameter edits made in the editor
//! (`IComponentHandler::performEdit`) are passed on to the processor with the next block, and
//! reported by the handle's `idle` so the host can write them into the session. The host creates `IMessage`/`IAttributeList` objects for the plugin
//! and proxies the component and controller connection points: their `notify` calls queue on the
//! sender's side and are delivered on the registered UI thread, so a processor posting every
//! block never runs controller work on the audio thread.
//!
//! Not hosted yet: sidechain (aux buses are kept inactive) and 64-bit processing.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod scan;

#[cfg(not(target_arch = "wasm32"))]
mod editor_keys;
#[cfg(not(target_arch = "wasm32"))]
#[allow(unsafe_code)]
mod ffi;
#[cfg(not(target_arch = "wasm32"))]
pub mod isolated;
#[cfg(not(target_arch = "wasm32"))]
mod load_error;
#[cfg(not(target_arch = "wasm32"))]
mod plugin;
mod preset;
#[cfg(not(target_arch = "wasm32"))]
mod registry;

#[cfg(not(target_arch = "wasm32"))]
pub use plugin::Vst3Plugin;
pub use preset::{PRESET_HEAD, preset_dirs, preset_is_for, preset_state};

use soundcraft_dsp::{Category, Plugin, PluginInfo};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;

/// Prefix of every hosted-VST3 plugin id.
pub const ID_PREFIX: &str = "vst3:";

/// The format's name in plugin activity notes.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const FORMAT: &str = "VST3";

/// The factory class category of audio processors (the only classes SoundCraft lists).
pub const AUDIO_MODULE_CLASS: &str = "Audio Module Class";

/// The 16-byte class id inside a `vst3:<32 hex digits>` SoundCraft id (`None` for other ids).
pub fn parse_id(id: &str) -> Option<[u8; 16]> {
    let hex = id.strip_prefix(ID_PREFIX)?;
    if hex.len() != 32 || !hex.is_ascii() {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, o) in out.iter_mut().enumerate() {
        let pair = hex.get(i * 2..i * 2 + 2)?;
        *o = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(out)
}

/// One plugin found by a scan.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Vst3Descriptor {
    /// SoundCraft id: `vst3:<class_id>`.
    pub id: String,
    /// The component's class id as 32 upper-case hex digits.
    pub class_id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    /// The VST3 SDK version the plugin was built with (when reported).
    pub sdk_version: String,
    /// The `|`-separated sub-categories, split (`["Fx", "Reverb"]`).
    pub sub_categories: Vec<String>,
    pub category: Category,
    pub is_instrument: bool,
    /// The `.vst3` bundle or file it lives in.
    pub path: PathBuf,
}

/// Why a VST3 operation failed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Vst3Error {
    #[error("cannot load VST3 plugin {0}: {1}")]
    Load(String, String),
    #[error("no VST3 plugin `{0}`")]
    NotFound(String),
    #[error("cannot create VST3 plugin `{0}`: {1}")]
    Instantiate(String, String),
    #[error("VST3 plugin `{0}` is still being tried in a separate process, before its first use")]
    Trying(String),
    #[error("VST3 processing: {0}")]
    Process(String),
    #[error("VST3 plugins are not supported on this platform")]
    Unsupported,
}

#[cfg(not(target_arch = "wasm32"))]
mod api {
    use super::{Path, PathBuf, Plugin, PluginInfo, Receiver, ScanRead, ScanState, Vst3Descriptor, Vst3Error, ffi, registry};

    pub fn cached() -> Option<Vec<Vst3Descriptor>> {
        registry::cached()
    }
    pub fn published_version() -> u64 {
        registry::published_version()
    }
    pub fn scan() -> Vec<Vst3Descriptor> {
        registry::scan()
    }
    pub fn rescan() -> Vec<Vst3Descriptor> {
        registry::rescan()
    }
    pub fn take_editor_transport_key() -> Option<super::EditorTransportKey> {
        super::editor_keys::take().map(|(shift, command)| super::EditorTransportKey { shift, command })
    }
    pub fn scan_new() -> Vec<Vst3Descriptor> {
        registry::scan_new()
    }
    pub fn scan_reporting(all: bool) -> ScanRead {
        registry::scan_reporting(all)
    }
    pub fn rescan_file(path: &Path) -> Result<usize, Vst3Error> {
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
    pub fn rescan_file_in_background(path: PathBuf) -> Option<Receiver<Result<usize, Vst3Error>>> {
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
    pub fn scan_paths(dirs: &[PathBuf]) -> Vec<Vst3Descriptor> {
        registry::scan_paths(dirs)
    }
    pub fn load_bundle(path: &Path) -> Result<Vec<Vst3Descriptor>, Vst3Error> {
        registry::load_bundle(path)
    }
    pub fn instantiate(id: &str) -> Result<Box<dyn Plugin>, Vst3Error> {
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
        ffi::release_dropped(ffi::Release::Frame);
    }
    pub fn shutdown() {
        crate::isolated::stop_helpers();
        ffi::release_dropped(ffi::Release::All);
        ffi::exit_modules();
    }
    pub fn hide_windows_for_exit() {
        #[cfg(windows)]
        ffi::hide_thread_windows();
    }
    pub fn component_state(state: &[u8]) -> &[u8] {
        ffi::split_state(state).map_or(state, |(component, _)| component)
    }
    pub fn register_ui_thread() {
        ffi::register_ui_thread();
    }
    #[cfg(any(windows, target_os = "macos"))]
    pub fn reads_of_process() -> Option<u64> {
        ffi::window::reads_of_process()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    pub fn reads_of_process() -> Option<u64> {
        None
    }
    #[cfg(target_os = "macos")]
    pub fn memory_of_process() -> Option<u64> {
        ffi::window::memory_of_process()
    }
    #[cfg(not(target_os = "macos"))]
    pub fn memory_of_process() -> Option<u64> {
        None
    }
    pub fn main_loop_stands_still() -> bool {
        #[cfg(target_os = "macos")]
        return ffi::window::main_loop_stands_still();
        #[cfg(not(target_os = "macos"))]
        false
    }
    pub fn run_main_loop() {
        #[cfg(target_os = "macos")]
        ffi::window::run_main_loop();
    }
}

#[cfg(target_arch = "wasm32")]
mod api {
    use super::{Path, PathBuf, Plugin, PluginInfo, Receiver, ScanRead, ScanState, Vst3Descriptor, Vst3Error};

    pub fn cached() -> Option<Vec<Vst3Descriptor>> {
        Some(Vec::new())
    }
    pub fn published_version() -> u64 {
        0
    }
    pub fn scan() -> Vec<Vst3Descriptor> {
        Vec::new()
    }
    pub fn rescan() -> Vec<Vst3Descriptor> {
        Vec::new()
    }
    pub fn take_editor_transport_key() -> Option<super::EditorTransportKey> {
        None
    }
    pub fn scan_new() -> Vec<Vst3Descriptor> {
        Vec::new()
    }
    pub fn scan_reporting(_all: bool) -> ScanRead {
        ScanRead::default()
    }
    pub fn rescan_file(_path: &Path) -> Result<usize, Vst3Error> {
        Err(Vst3Error::Unsupported)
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
    pub fn rescan_file_in_background(_path: PathBuf) -> Option<Receiver<Result<usize, Vst3Error>>> {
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
    pub fn scan_paths(_dirs: &[PathBuf]) -> Vec<Vst3Descriptor> {
        Vec::new()
    }
    pub fn load_bundle(_path: &Path) -> Result<Vec<Vst3Descriptor>, Vst3Error> {
        Err(Vst3Error::Unsupported)
    }
    pub fn instantiate(_id: &str) -> Result<Box<dyn Plugin>, Vst3Error> {
        Err(Vst3Error::Unsupported)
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
    pub fn hide_windows_for_exit() {}
    pub fn component_state(state: &[u8]) -> &[u8] {
        state
    }
    pub fn register_ui_thread() {}
    pub fn reads_of_process() -> Option<u64> {
        None
    }
    pub fn memory_of_process() -> Option<u64> {
        None
    }
    pub fn main_loop_stands_still() -> bool {
        false
    }
    pub fn run_main_loop() {}
}

/// Every plugin in the standard VST3 folders, `VST3_PATH` and folders added with
/// [`add_search_dir`] or [`set_search_dirs`]. Scanned on first call (loads each binary and reads its factory, but
/// creates no plugin instances), then cached in memory.
pub fn scan() -> Vec<Vst3Descriptor> {
    api::scan()
}

/// Forgets the cached scan (and remembered failures) and scans again. The scan runs without
/// holding the registry lock, so [`scan`] and [`cached`] answer from the previous list meanwhile.
pub fn rescan() -> Vec<Vst3Descriptor> {
    api::rescan()
}

/// A Space press made while a plugin's editor window had the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorTransportKey {
    pub shift: bool,
    /// Ctrl (Windows, Linux) or Cmd (macOS).
    pub command: bool,
}

/// The Space press waiting from a plugin editor window, if any; each press is returned once. The
/// app maps it to the same transport command as Space in its own window. Only Windows editors
/// report keys so far; elsewhere this is always `None`.
pub fn take_editor_transport_key() -> Option<EditorTransportKey> {
    api::take_editor_transport_key()
}

/// Hides the app's windows (Windows only; elsewhere nothing happens). Called at exit before plugins
/// are unloaded, which can take seconds: the window disappears at once instead of showing "Not
/// responding" until the process ends. Call it on the thread that owns the windows.
pub fn hide_windows_for_exit() {
    api::hide_windows_for_exit()
}

/// Scans for new and changed plugin files only: a file already read whose modified time hasn't changed is not read
/// again. The first scan reads everything.
pub fn scan_new() -> Vec<Vst3Descriptor> {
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
pub fn rescan_file(path: &Path) -> Result<usize, Vst3Error> {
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
    Ready(Vec<Vst3Descriptor>),
    /// Still scanning: `done` of `total` files so far (`total` is 0 until the files are listed).
    Scanning { done: usize, total: usize },
}

/// Whether the plugin list is ready. Copies nothing and starts nothing, so a UI can ask every
/// frame while it draws the scan's progress ([`scan_progress`]).
pub fn scan_done() -> bool {
    is_scanned()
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
pub fn rescan_file_in_background(path: PathBuf) -> Option<Receiver<Result<usize, Vst3Error>>> {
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
pub fn scan_paths(dirs: &[PathBuf]) -> Vec<Vst3Descriptor> {
    api::scan_paths(dirs)
}

/// The plugins of the last scan, without scanning: `None` until something has scanned.
pub fn cached() -> Option<Vec<Vst3Descriptor>> {
    api::cached()
}

/// Registers the calling thread as the host's UI thread: the only thread that may run plugin
/// callbacks with a UI-thread contract (editor calls and `IConnectionPoint::notify`). Call it
/// once at start-up, before plugins are scanned or instantiated. The first registration is
/// authoritative for the process; a thread's name is never treated as proof of identity. On
/// macOS the platform's own main-thread check is authoritative instead.
pub fn register_ui_thread() {
    api::register_ui_thread()
}

/// How much this process has read from files so far, plugins included: how many times on Windows, how many bytes that
/// came from a disk on macOS, `None` elsewhere. No plugin says when it has loaded its sounds, but while one does, this
/// goes up.
pub fn reads_of_process() -> Option<u64> {
    api::reads_of_process()
}

/// How many bytes of memory this process takes up now (macOS; `None` elsewhere). It grows while a plugin loads sounds
/// that the system still had in memory, which [`reads_of_process`] doesn't show there.
pub fn memory_of_process() -> Option<u64> {
    api::memory_of_process()
}

/// Whether plugins of any format may leave work for the main thread that nothing does (macOS): this is that thread, and
/// no run loop runs on it, as in a program without a window.
pub fn main_loop_stands_still() -> bool {
    api::main_loop_stands_still()
}

/// Does what plugins left for the main thread, where [`main_loop_stands_still`]. Some instruments only have their sounds
/// after it, and some go silent for good, so it is no default.
pub fn run_main_loop() {
    api::run_main_loop()
}

/// Paints the app's window from a helper thread. Windows sends a paint only once no other message
/// waits, which plugin windows can keep up for good; one asked for here waits its turn among them.
/// It is not sent directly: that would start a frame inside whatever call of a plugin looks for
/// messages just then, and the frame may close that very plugin.
#[cfg(windows)]
pub use ffi::window::Repainter;

/// How many times the list of the last scan was replaced: a window that shows the catalog compares two of these to see
/// that a scan, run from anywhere (a menu's background scan, a script's rescan), published again, whatever it found.
pub fn published_version() -> u64 {
    api::published_version()
}

/// Shuts plugin hosting down: runs the module exit of every loaded binary that has no live
/// instance left, each on the thread that loaded it; later loads fail. Call it on the main
/// thread once the plugin instances are gone, before the process exits. Without it the exits
/// run from an exit handler, by which time some plugins have already torn down state they need
/// (HALion Sonic crashes in its module exit after it has been used). It also stops the scan helper
/// processes that are running and starts no more, so a plugin stuck while loading cannot outlive
/// the app (the helpers' time limit runs only in the app that started them); the scans that were
/// using them end with their files unread, which the next launch reads again.
pub fn shutdown() {
    api::shutdown()
}

/// Lets go of the plugins that were dropped: on another thread than the UI thread that made them (VST3 wants that done
/// there), or on the UI thread since the call before last (their own windows may still have had messages on the way).
/// Call it on the UI thread once per frame (a no-op elsewhere). Making a plugin there and [`shutdown`] do it too. A
/// program that never calls it has no window, and there a plugin dropped on the UI thread goes at once.
pub fn release_dropped() {
    api::release_dropped();
}

/// The audio module classes in one `.vst3` bundle or file.
pub fn load_bundle(path: &Path) -> Result<Vec<Vst3Descriptor>, Vst3Error> {
    api::load_bundle(path)
}

/// Creates a plugin by `vst3:<class id>`, prepared for 48 kHz stereo with 1024-frame blocks (like
/// `soundcraft_dsp::create`), with the reason when it fails.
pub fn instantiate(id: &str) -> Result<Box<dyn Plugin>, Vst3Error> {
    api::instantiate(id)
}

/// Like [`instantiate`], but returns the concrete [`Vst3Plugin`] (for its extra methods, such
/// as [`Vst3Plugin::editor_size`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn instantiate_plugin(id: &str) -> Result<Vst3Plugin, Vst3Error> {
    registry::instantiate_plugin(id)
}

/// The component's part of a state from [`Plugin::save_state`]: all that the plugin sounds by. The edit controller's
/// part holds what its editor shows. Bytes that are not such a state come back whole.
pub fn component_state(state: &[u8]) -> &[u8] {
    api::component_state(state)
}

/// Creates a plugin by `vst3:<class id>`; `None` if unknown or it fails to load.
pub fn create(id: &str) -> Option<Box<dyn Plugin>> {
    parse_id(id)?;
    match api::instantiate(id) {
        Ok(p) => Some(p),
        Err(Vst3Error::Trying(_)) => None,
        Err(e) => {
            log::warn!("{e}");
            None
        }
    }
}

/// The description of a `vst3:<class id>` plugin. The first call for a type instantiates it once
/// to read its parameters; the result is cached (and leaked, see the crate docs).
pub fn plugin_info(id: &str) -> Option<&'static PluginInfo> {
    api::plugin_info(id)
}

/// The name of this plugin while it is kept switched off because an earlier run ended inside it
/// (`soundcraft_dsp::plugin_activity::hold`).
pub fn held_name(id: &str) -> Option<String> {
    api::held_name(id)
}

/// Whether a `vst3:<class id>` plugin turns a mono input into a stereo output. Learned with its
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

/// Whether this thread may ask a VST3 plugin to turn text into a value. The plugin's parser is
/// main-thread only (`IEditController::getParamValueByString`), so elsewhere the answer is always "no value".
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
        let id = "vst3:0123456789ABCDEFfedcba9876543210";
        assert_eq!(parse_id(id), Some([0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0xFE, 0xDC, 0xBA, 0x98, 0x76, 0x54, 0x32, 0x10]));
        assert_eq!(parse_id("vst3:"), None);
        assert_eq!(parse_id("vst3:0123"), None);
        assert_eq!(parse_id("vst3:0123456789ABCDEF0123456789ABCDEG"), None);
        assert_eq!(parse_id("vst3:ééééééééééééééééé"), None);
        assert_eq!(parse_id("VST3:0123456789ABCDEF0123456789ABCDEF"), None);
        assert_eq!(parse_id("clap:x"), None);
        assert_eq!(parse_id("eq_7band"), None);
    }

    #[test]
    fn non_vst3_ids_are_rejected_without_scanning() {
        assert!(create("eq_7band").is_none());
        assert!(create("clap:com.x").is_none());
        assert!(plugin_info("reverb").is_none());
    }

    #[test]
    fn garbage_files_are_errors_not_crashes() {
        // The unknown ids below are looked up by a scan: of the test folders only.
        set_system_folders(false);
        let d = std::env::temp_dir().join(format!("soundcraft-vst3-garbage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let arch = if cfg!(target_os = "macos") {
            "MacOS"
        } else if cfg!(windows) {
            "x86_64-win"
        } else {
            "x86_64-linux"
        };
        let exe = if cfg!(target_os = "macos") {
            "Bundle"
        } else if cfg!(windows) {
            "Bundle.vst3"
        } else {
            "Bundle.so"
        };
        std::fs::create_dir_all(d.join(format!("Bundle.vst3/Contents/{arch}"))).unwrap();
        std::fs::write(d.join("garbage.vst3"), b"\x7fELF this is not a plugin \x00\x01\x02").unwrap();
        std::fs::write(d.join("empty.vst3"), b"").unwrap();
        std::fs::write(d.join(format!("Bundle.vst3/Contents/{arch}/{exe}")), [0xcf, 0xfa, 0xed, 0xfe, 1, 2, 3]).unwrap();
        std::fs::create_dir_all(d.join("NoBinary.vst3/Contents")).unwrap();
        for f in ["garbage.vst3", "empty.vst3", "Bundle.vst3", "NoBinary.vst3", "missing.vst3"] {
            assert!(load_bundle(&d.join(f)).is_err(), "{f}");
        }
        assert!(scan_paths(std::slice::from_ref(&d)).is_empty());
        let _guard = registry_test_guard();
        let missing = "vst3:00000000000000000000000000000000";
        assert!(create(missing).is_none());
        assert!(plugin_info(missing).is_none());
        assert!(instantiate(missing).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A binary the system refuses to load reports the system's reason (missing library, wrong
    /// glibc, not an ELF file), not just "dlopen failed".
    #[test]
    fn a_binary_that_does_not_load_says_why() {
        let d = std::env::temp_dir().join(format!("soundcraft-vst3-reason-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("garbage.vst3");
        std::fs::write(&f, b"\x7fELF this is not a plugin \x00\x01\x02").unwrap();
        let msg = load_bundle(&f).err().map(|e| e.to_string()).unwrap_or_default();
        let reason = msg.split_once("failed: ").map_or("", |(_, r)| r.trim());
        assert!(!reason.is_empty(), "no reason in: {msg}");
        if cfg!(windows) {
            assert!(msg.contains("is damaged"), "nothing on what is wrong: {msg}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    // Unix only: the test points a ".vst3" at a system library through a symlink.
    #[cfg(unix)]
    #[test]
    fn a_real_library_without_the_vst3_export_is_rejected() {
        // A system library loads fine but has no `GetPluginFactory`.
        // (macOS system libraries live only in the dyld shared cache, not as files.)
        let lib = if cfg!(target_os = "macos") {
            None
        } else {
            ["/lib/x86_64-linux-gnu/libz.so.1", "/usr/lib/libz.so.1", "/lib64/libz.so.1"].iter().map(PathBuf::from).find(|p| p.exists())
        };
        let Some(lib) = lib else { return };
        let d = std::env::temp_dir().join(format!("soundcraft-vst3-nolib-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        // Point a single-file ".vst3" at it via a symlink (no copying of binaries).
        std::os::unix::fs::symlink(&lib, d.join("z.vst3")).unwrap();
        let e = load_bundle(&d.join("z.vst3")).unwrap_err();
        assert!(e.to_string().contains("not a VST3 plugin"), "{e}");
        assert!(e.to_string().contains("GetPluginFactory"), "the system's reason names the missing export: {e}");
        let _ = std::fs::remove_dir_all(&d);
    }
}
