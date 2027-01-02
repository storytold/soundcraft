//! Scanning in helper processes, with the results kept on disk.
//!
//! Scanning loads each `.vst3` and runs its module entry and factory: the plugin's own code. Done
//! in the app, one plugin that crashes there takes the app down with it (an access violation, or a
//! C++ exception unwinding into Rust, which aborts with "Rust cannot catch foreign exceptions"),
//! and the window freezes for the whole scan because it runs where it was asked from, on the UI
//! thread. Measured on one Windows machine with ~700 VST3 files: the scan froze the window for
//! minutes, stopped on a licence dialog for as long as it stayed open, held 2.1 GB of loaded
//! modules, and was then killed by iZotope Insight 2.
//!
//! So each file is loaded by a short-lived copy of the app started with [`WORKER_ARG`], which
//! prints what it found on one line and exits. A helper that crashes, aborts or hangs costs that
//! one file: it is logged by name, remembered, and skipped. The app itself loads a plugin only
//! when one is inserted. Several helpers run at once, so the scan is also faster than loading the
//! files one after another in-process.
//!
//! Results are kept in a cache file keyed by each binary's size and modification time, so a
//! later launch scans only what was added or changed. A file that crashed the scanner stays
//! skipped until it changes or a rescan is asked for (`engine.vst3_plugins {rescan: true}`).
//!
//! A plugin's first use goes the same way ([`first_use`]): a helper makes an instance before the plugin's code runs in
//! the app, so one that crashes there is refused by name and the session stays open.
//!
//! Off unless the app calls [`enable`] (tests and library users scan in-process, as before).

use crate::Vst3Descriptor;
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError, mpsc};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// The argument that turns the app into a one-file scanner: `<exe> --plugin-scan-worker vst3 <path>`.
pub const WORKER_ARG: &str = "--plugin-scan-worker";
/// The format word after [`WORKER_ARG`] that this crate answers.
const FORMAT: &str = "vst3";
/// After the format: make one plugin rather than list a file's, `<exe> --plugin-scan-worker vst3 --try <id> <path>`.
const TRY_ARG: &str = "--try";
/// After the file to scan: the standard input is held by the app, so end with it ([`end_with_the_app`]). Said, not
/// guessed: the running app may be older than the one an update left on disk, and give its helper no standard input.
const WATCH_ARG: &str = "--end-with-app";
/// Marks the result line, so whatever a plugin prints to standard output is ignored.
const RESULT_PREFIX: &str = "SOUNDCRAFT-PLUGIN-SCAN ";
/// A helper still running after this is killed and its file skipped. Generous on purpose: some
/// plugins show a licence or activation dialog while they load and wait for it to be answered.
const TIMEOUT: Duration = Duration::from_secs(120);
/// After a helper has answered, how long it may take to exit before it is stopped. A plugin can hang
/// in its own module exit; its answer is already in.
const EXIT_GRACE: Duration = Duration::from_secs(10);
/// How long to wait for an answer still on its way through the pipe after the helper has gone.
const READ_GRACE: Duration = Duration::from_secs(5);
/// Most helpers at once (each one is a whole process with a plugin loaded in it).
const MAX_WORKERS: usize = 8;

/// How many helpers run at once.
fn workers() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, MAX_WORKERS)
}
/// The most output read from one helper (a plugin printing without end can't fill memory).
const MAX_OUTPUT: u64 = 64 * 1024 * 1024;
/// The longest line of output kept: the answer for a shell plugin with many classes is the largest.
const MAX_LINE: usize = 16 * 1024 * 1024;
/// Bumped when the cache's shape or meaning changes; an older file is ignored.
const CACHE_VERSION: u32 = 2;

struct Config {
    exe: PathBuf,
    cache: Option<PathBuf>,
    confirm_first_load: bool,
}

static CONFIG: OnceLock<Config> = OnceLock::new();

/// Scan in helper processes started from `exe` (the running app, which must call [`worker_main`]
/// first thing in `main`), keeping results in `cache` when given. Only the first call counts.
pub fn enable(exe: PathBuf, cache: Option<PathBuf>) {
    let _ = CONFIG.set(Config { exe, cache, confirm_first_load: false });
}

/// Like [`enable`], but when the CLI persists discovery results, check each requested id
/// in a fresh helper before its first instance, whatever is kept on disk. Catalog entries alone are for listing.
pub fn enable_for_cli(exe: PathBuf, cache: Option<PathBuf>) {
    let _ = CONFIG.set(Config { exe, confirm_first_load: cache.is_some(), cache });
}

pub fn enabled() -> bool {
    CONFIG.get().is_some()
}

/// An earlier run left results on disk that this version can use.
pub(crate) fn has_cache() -> bool {
    CONFIG.get().and_then(|c| c.cache.as_deref()).is_some_and(|p| !read_cache(p).is_empty())
}

/// Which helpers are running, and whether the app is quitting. A helper outlives the app that
/// started it, and its [`TIMEOUT`] and kill run only in that app, so a quit stops them first.
struct Gate {
    stopping: AtomicBool,
    live: AtomicUsize,
}

/// Held while a helper runs, so a quit can tell when the last one has gone.
struct Live<'a>(&'a Gate);

impl Gate {
    const fn new() -> Self {
        Self { stopping: AtomicBool::new(false), live: AtomicUsize::new(0) }
    }

    /// Counts a helper about to start, or `None` once a quit has begun. Counted before the flag is
    /// read, so a helper is either refused or seen by [`Gate::stop`].
    fn enter(&self) -> Option<Live<'_>> {
        self.live.fetch_add(1, Ordering::SeqCst);
        let live = Live(self);
        (!self.stopping.load(Ordering::SeqCst)).then_some(live)
    }

    fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    /// Refuses new helpers, then waits (at most `wait`) for the running ones to stop. True when none is left.
    fn stop(&self, wait: Duration) -> bool {
        self.stopping.store(true, Ordering::SeqCst);
        let until = Instant::now() + wait;
        while self.live.load(Ordering::SeqCst) > 0 {
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }
}

impl Drop for Live<'_> {
    fn drop(&mut self) {
        self.0.live.fetch_sub(1, Ordering::SeqCst);
    }
}

static GATE: Gate = Gate::new();

/// How long a quit waits for the running helpers to be stopped (each gets 2 s).
const QUIT_WAIT: Duration = Duration::from_secs(5);

/// For the app's exit: stops every running helper and starts no more, so a plugin stuck while
/// loading cannot outlive the app. The scans that were using them end with their files unread (not
/// cached, so the next launch reads them again). Only the first quit counts; there is no way back.
pub(crate) fn stop_helpers() {
    if !GATE.stop(QUIT_WAIT) {
        log::warn!("a VST3 scan helper was still running when the app quit");
    }
}

/// Files handled so far in the current scan, and how many it has (for a progress display).
static DONE: AtomicUsize = AtomicUsize::new(0);
static TOTAL: AtomicUsize = AtomicUsize::new(0);

pub fn progress() -> (usize, usize) {
    (DONE.load(Ordering::Relaxed), TOTAL.load(Ordering::Relaxed))
}

pub(crate) fn start_progress(total: usize) {
    DONE.store(0, Ordering::Relaxed);
    TOTAL.store(total, Ordering::Relaxed);
}

pub(crate) fn step_progress() {
    DONE.fetch_add(1, Ordering::Relaxed);
}

/// Tests share these counters with every scan in this process. Hold this across a value the test
/// stored and the read that checks it. A scan holds it for the whole pass that resets the counters.
#[cfg(test)]
pub(crate) fn hold_progress() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What scanning one file came to.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    /// Loaded; its audio module classes (possibly none).
    Found(Vec<Vst3Descriptor>),
    /// Refused cleanly (not a plugin, no factory, missing dependency…).
    Failed(String),
    /// The helper died without answering (the plugin crashed or aborted it).
    Crashed(String),
    /// The helper was still running after [`TIMEOUT`] and was killed.
    TimedOut,
    /// The scanner itself could not start a helper or its reader (a temporary lack of resources).
    /// Not the plugin's doing, so never kept in the cache: the next scan tries again.
    #[serde(skip)]
    NotStarted(String),
}

/// The size and modification time of a file's binary: a changed plugin is scanned again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    size: u64,
    modified_ns: u64,
}

fn stamp(bundle: &Path) -> Option<Stamp> {
    let binary = crate::scan::bundle_binary(bundle).unwrap_or_else(|| bundle.to_path_buf());
    let m = std::fs::metadata(binary).ok()?;
    let modified = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(Stamp { size: m.len(), modified_ns: u64::try_from(modified.as_nanos()).unwrap_or(u64::MAX) })
}

/// A path as the bytes (Unix) or UTF-16 units (Windows) the system stores it in, so a path that is
/// not valid Unicode survives the cache file unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct NativePath(PathBuf);

impl NativePath {
    #[cfg(unix)]
    fn units(&self) -> Vec<u32> {
        use std::os::unix::ffi::OsStrExt;
        self.0.as_os_str().as_bytes().iter().map(|&b| u32::from(b)).collect()
    }
    #[cfg(unix)]
    fn from_units(units: &[u32]) -> Option<Self> {
        use std::os::unix::ffi::OsStringExt;
        let bytes: Option<Vec<u8>> = units.iter().map(|&u| u8::try_from(u).ok()).collect();
        Some(Self(PathBuf::from(std::ffi::OsString::from_vec(bytes?))))
    }
    #[cfg(windows)]
    fn units(&self) -> Vec<u32> {
        use std::os::windows::ffi::OsStrExt;
        self.0.as_os_str().encode_wide().map(u32::from).collect()
    }
    #[cfg(windows)]
    fn from_units(units: &[u32]) -> Option<Self> {
        use std::os::windows::ffi::OsStringExt;
        let wide: Option<Vec<u16>> = units.iter().map(|&u| u16::try_from(u).ok()).collect();
        Some(Self(PathBuf::from(std::ffi::OsString::from_wide(&wide?))))
    }
    #[cfg(not(any(unix, windows)))]
    fn units(&self) -> Vec<u32> {
        self.0.to_string_lossy().chars().map(u32::from).collect()
    }
    #[cfg(not(any(unix, windows)))]
    fn from_units(units: &[u32]) -> Option<Self> {
        units.iter().map(|&u| char::from_u32(u)).collect::<Option<String>>().map(|s| Self(PathBuf::from(s)))
    }
}

impl Serialize for NativePath {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.units().serialize(s)
    }
}

impl<'de> Deserialize<'de> for NativePath {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let units = Vec::<u32>::deserialize(d)?;
        Self::from_units(&units).ok_or_else(|| serde::de::Error::custom("not a path"))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheEntry {
    path: NativePath,
    stamp: Stamp,
    outcome: Outcome,
}

#[derive(Debug, Serialize, Deserialize)]
struct CacheFile {
    version: u32,
    entries: Vec<CacheEntry>,
}

fn read_cache(path: &Path) -> HashMap<PathBuf, CacheEntry> {
    let Ok(text) = std::fs::read_to_string(path) else { return HashMap::new() };
    match serde_json::from_str::<CacheFile>(&text) {
        Ok(f) if f.version == CACHE_VERSION => f.entries.into_iter().map(|e| (e.path.0.clone(), e)).collect(),
        Ok(_) => HashMap::new(),
        Err(e) => {
            log::warn!("ignoring the VST3 scan cache {}: {e}", path.display());
            HashMap::new()
        }
    }
}

fn write_cache(path: &Path, entries: Vec<CacheEntry>) {
    // The entry's key holds the path, and `from_cache` puts it back: as JSON text, one path that is not
    // valid Unicode would fail the whole file.
    let entries = entries.into_iter().map(|e| CacheEntry { outcome: e.outcome.for_bundle(Path::new("")), ..e }).collect();
    match serde_json::to_string(&CacheFile { version: CACHE_VERSION, entries }) {
        Ok(text) => save(path, &text),
        Err(e) => log::warn!("cannot save the VST3 scan cache: {e}"),
    }
}

/// Replaced as a whole, so neither a crash nor a second app process writing it can leave a half file behind.
fn save(path: &Path, text: &str) {
    let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| {
        craft_atomic::atomic_write(path, text.as_bytes()).or_else(|e| {
            // The cache can be made again: a file this account can't write (one left by a run with another account) is
            // replaced, not kept for good. A folder that can't be written fails the removal too, and keeps its error.
            if e.kind() != std::io::ErrorKind::PermissionDenied || std::fs::remove_file(path).is_err() {
                return Err(e);
            }
            craft_atomic::atomic_write(path, text.as_bytes())
        })
    });
    if let Err(e) = written {
        log::warn!("cannot save the VST3 scan cache {}: {e}", path.display());
    }
}

/// In the helper: if `args` (the app's arguments after the program name, as `args_os` gives them) ask for a VST3 scan, load
/// that one file (or, with `--try`, make one plugin in it), print the result line and return the exit code; otherwise `None`. Call before
/// anything else in `main` (in particular before the logger opens the user's log file).
pub fn worker_main(args: &[std::ffi::OsString]) -> Option<i32> {
    let (Some(flag), Some(format), Some(path)) = (args.first(), args.get(1), args.get(2)) else { return None };
    if flag != WORKER_ARG || format != FORMAT {
        return None;
    }
    let read = match (args.get(3).and_then(|id| id.to_str()), args.get(4)) {
        (Some(id), Some(bundle)) if path == TRY_ARG => {
            end_with_the_app();
            // As in the app, a new plugin gets its connection messages only on the declared UI thread.
            crate::register_ui_thread();
            crate::registry::try_out(Path::new(bundle), id).map(|d| vec![d])
        }
        (watch, _) => {
            if watch == Some(WATCH_ARG) {
                end_with_the_app();
            }
            crate::registry::load_bundle(Path::new(path))
        }
    };
    let outcome = match read {
        // The path is left out: the parent knows which file it asked about, and a path that is not
        // valid Unicode could not be written as JSON.
        Ok(mut found) => {
            for d in &mut found {
                d.path = PathBuf::new();
            }
            Outcome::Found(found)
        }
        Err(e) => Outcome::Failed(e.to_string()),
    };
    let line = serde_json::to_string(&outcome).unwrap_or_else(|e| format!("{{\"failed\":\"cannot encode the result: {e}\"}}"));
    let mut out = std::io::stdout().lock();
    // Starts on a line of its own, even if the plugin left output without a newline.
    let _ = writeln!(out, "\n{RESULT_PREFIX}{line}");
    let _ = out.flush();
    drop(out);
    // The module exits, here on the thread that ran the entries (see `shutdown`).
    crate::shutdown();
    Some(0)
}

/// How a helper ended, for the log ("exit code 0xC0000005 (access violation)").
fn describe(status: ExitStatus) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return format!("killed by signal {sig}");
        }
    }
    match status.code() {
        Some(code) => {
            let raw = code as u32;
            let what = match raw {
                0xC000_0005 => " (access violation)",
                0xC000_0409 => " (aborted: fail-fast, such as a C++ exception reaching Rust)",
                0xC000_00FD => " (stack overflow)",
                0xC000_001D => " (illegal instruction)",
                _ => "",
            };
            if cfg!(windows) { format!("exit code 0x{raw:08X}{what}") } else { format!("exit code {code}") }
        }
        None => "no exit code".to_string(),
    }
}

/// A helper's output pipe, which can be waited on without blocking.
#[cfg(unix)]
trait Waitable: std::os::fd::AsFd {}
#[cfg(unix)]
impl<T: std::os::fd::AsFd> Waitable for T {}
#[cfg(windows)]
trait Waitable: std::os::windows::io::AsRawHandle {}
#[cfg(windows)]
impl<T: std::os::windows::io::AsRawHandle> Waitable for T {}
#[cfg(not(any(unix, windows)))]
trait Waitable {}
#[cfg(not(any(unix, windows)))]
impl<T> Waitable for T {}

/// Reads a helper's output and sends its marked result line as soon as that line is complete: not
/// at end of file, because a process the plugin started (a licence agent) can inherit the pipe and
/// keep it open after the helper has answered and gone. Other lines are dropped as they are read
/// and a line is never kept longer than [`MAX_LINE`], so a plugin printing without end can't fill
/// memory; reading stops for good after [`MAX_OUTPUT`] bytes.
fn read_result(mut out: impl Read + Waitable, tx: &mpsc::Sender<String>, cancel: &AtomicBool) {
    let mut line: Vec<u8> = Vec::new();
    // The line being read ran past [`MAX_LINE`] before its end; the rest of it is dropped.
    let mut too_long = false;
    let mut total: u64 = 0;
    let mut chunk = [0u8; 8192];
    let prefix = RESULT_PREFIX.as_bytes();
    let answer = |line: &[u8]| -> Option<String> {
        // Found anywhere in the line: a plugin may have printed something before it without a newline.
        let at = line.windows(prefix.len()).position(|w| w == prefix)?;
        let rest = line.get(at.saturating_add(prefix.len())..).unwrap_or_default();
        Some(String::from_utf8_lossy(rest).trim_end().to_string())
    };
    while total < MAX_OUTPUT {
        let n = match read_ready(&mut out, &mut chunk, cancel) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => return,
        };
        total = total.saturating_add(n as u64);
        for &b in chunk.get(..n).unwrap_or_default() {
            if b == b'\n' {
                if !too_long && let Some(a) = answer(&line) {
                    let _ = tx.send(a);
                    return;
                }
                line.clear();
                too_long = false;
            } else if !too_long {
                line.push(b);
                if line.len() > MAX_LINE {
                    too_long = true;
                    line.clear();
                }
            }
        }
    }
    // A last line without its newline.
    if !too_long && let Some(a) = answer(&line) {
        let _ = tx.send(a);
    }
}

/// Reads what is there, waiting at most a moment for it, so a cancelled reader stops even while a
/// process that inherited the pipe keeps it open. `Ok(0)` is end of file, an error is cancelled or
/// failed.
fn read_ready(out: &mut (impl Read + Waitable), buf: &mut [u8], cancel: &AtomicBool) -> std::io::Result<usize> {
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        if wait_readable(out, Duration::from_millis(100))? {
            return out.read(buf);
        }
    }
}

/// Whether `out` has bytes (or end of file) to read within `timeout`.
#[cfg(unix)]
fn wait_readable(out: &impl std::os::fd::AsFd, timeout: Duration) -> std::io::Result<bool> {
    use std::os::fd::AsRawFd;
    let mut p = libc::pollfd { fd: out.as_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
    let ms = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
    // SAFETY: `p` is one valid pollfd that lives for the call, and `out` keeps its descriptor open.
    #[allow(unsafe_code)]
    // SAFETY: p is one valid pollfd that lives for the call, and out keeps its descriptor open.
    let n = unsafe { libc::poll(&mut p, 1, ms) };
    if n < 0 {
        let e = std::io::Error::last_os_error();
        return if e.kind() == std::io::ErrorKind::Interrupted { Ok(false) } else { Err(e) };
    }
    Ok(n > 0)
}

/// Whether `out` has bytes (or end of file) to read within `timeout`.
#[cfg(windows)]
fn wait_readable(out: &impl std::os::windows::io::AsRawHandle, timeout: Duration) -> std::io::Result<bool> {
    let deadline = Instant::now() + timeout;
    loop {
        let mut avail: u32 = 0;
        // SAFETY: the handle is `out`'s open pipe; only `avail` is written, the optional buffers are null.
        #[allow(unsafe_code)]
        // SAFETY: the handle is out's open pipe; only avail is written, the optional buffers are null.
        let ok = unsafe {
            windows_sys::Win32::System::Pipes::PeekNamedPipe(
                out.as_raw_handle(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut avail,
                std::ptr::null_mut(),
            )
        };
        // A broken pipe (the writers are gone) is reported to the read as end of file.
        if ok == 0 || avail > 0 {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(not(any(unix, windows)))]
fn wait_readable(_out: &impl Read, _timeout: Duration) -> std::io::Result<bool> {
    Ok(true)
}

/// In a helper: ends this process once the app is gone, crashed or killed, whatever the plugin is
/// doing. The app holds the other end of the standard input and never writes to it. Waited for in short turns, not in
/// one read: on Windows a pending read would block a plugin whose runtime looks at the standard input as it loads.
fn end_with_the_app() {
    // Its own handle, taken before the plugin loads: one that closes or replaces the standard input doesn't end the helper.
    #[cfg(unix)]
    let input = std::os::fd::AsFd::as_fd(&std::io::stdin()).try_clone_to_owned();
    #[cfg(windows)]
    let input = std::os::windows::io::AsHandle::as_handle(&std::io::stdin()).try_clone_to_owned();
    #[cfg(any(unix, windows))]
    let watching = input.and_then(|input| {
        let mut input = std::fs::File::from(input);
        let (started, running) = mpsc::channel::<()>();
        let watch = move || {
            let _ = started.send(());
            loop {
                let ready = wait_readable(&input, Duration::from_millis(500));
                match ready.and_then(|ready| if ready { input.read(&mut [0u8; 16]).map(|n| n == 0) } else { Ok(false) }) {
                    Ok(true) => crate::ffi::end_now(),
                    Ok(false) => {}
                    // Only the end of the input says the app is gone. A failed look doesn't.
                    Err(_) => std::thread::sleep(Duration::from_millis(500)),
                }
            }
        };
        std::thread::Builder::new().name("plugin-helper-watch".into()).spawn(watch)?;
        // On Windows no new thread gets going while a file that hangs in its start-up code is loaded, so this one has to be.
        let _ = running.recv();
        Ok(())
    });
    #[cfg(any(unix, windows))]
    if let Err(e) = watching {
        log::warn!("a plugin helper can't watch for the end of the app: {e}");
    }
}

/// Tells the reader thread to stop when the scan of one helper is over.
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Stops a helper and gives it a moment to be gone. Not waited for without end: a plugin stuck in
/// the system's loader can outlive a kill, and the scan must go on without it.
fn stop(child: &mut Child) {
    let _ = child.kill();
    let until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < until {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    reap_later(child.id());
}

/// Hands a helper that was killed but has not exited yet (stuck in the system's loader, say) to the
/// reaper thread, which collects it once it does exit, so it does not stay a zombie process.
fn reap_later(pid: u32) {
    static REAPER: OnceLock<Option<mpsc::Sender<u32>>> = OnceLock::new();
    let tx = REAPER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<u32>();
        let spawned = std::thread::Builder::new().name("plugin-scan-reap".into()).spawn(move || {
            let mut pids: Vec<u32> = Vec::new();
            loop {
                match rx.recv_timeout(Duration::from_millis(500)) {
                    Ok(pid) => pids.push(pid),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
                pids.retain(|&pid| !reaped(pid));
            }
        });
        spawned.ok().map(|_| tx)
    });
    if let Some(tx) = tx {
        let _ = tx.send(pid);
    }
}

/// Whether the killed helper `pid` has exited and been collected. Only a child of this process
/// can be collected this way.
#[cfg(unix)]
fn reaped(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else { return true };
    #[allow(unsafe_code)]
    // SAFETY: waitpid takes a pid and an optional status pointer, null here; WNOHANG never blocks.
    let r = unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
    // Collected now, or not our child any more.
    r == pid || (r < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD))
}

#[cfg(not(unix))]
fn reaped(_pid: u32) -> bool {
    true
}

impl Outcome {
    /// Only the bundle we found on disk determines what gets loaded. Neither the helper's
    /// answer nor the cached descriptors may point the host at a different binary.
    fn for_bundle(mut self, bundle: &Path) -> Self {
        if let Self::Found(found) = &mut self {
            for d in found {
                bundle.clone_into(&mut d.path);
            }
        }
        self
    }

    /// Whether the next start may use this without reading the file again. A clean refusal may not: it can come from a
    /// missing dependency, which the user may install later without changing the plugin file. Nor may a helper that
    /// could not be started, which says nothing about the file.
    fn is_kept(&self) -> bool {
        !matches!(self, Self::Failed(_) | Self::NotStarted(_))
    }
}

/// What the helper's marked line says.
fn decode(answer: &str, status: Option<ExitStatus>, bundle: &Path) -> Outcome {
    match serde_json::from_str::<Outcome>(answer) {
        Ok(Outcome::NotStarted(_)) => Outcome::Crashed("unreadable answer".to_string()),
        Ok(o) => o.for_bundle(bundle),
        Err(e) => Outcome::Crashed(format!("unreadable answer ({e}){}", status.map_or(String::new(), |s| format!(", {}", describe(s))))),
    }
}

/// Why a plugin may not be loaded in this process ([`first_use`]).
pub(crate) enum Refused {
    /// A helper is trying it, and this thread doesn't wait for the answer ([`set_waiting`]).
    Trying,
    /// It must not be loaded here: it crashed or hung the helper.
    Because(String),
}

/// Before a plugin's code first runs in this process, has a helper make an instance of it. When no helper could tell
/// (helpers are off, one could not start, or the plugin refused to start there), it is loaded here as if there were none.
///
/// The helper runs on a thread of its own. This one waits for it, unless it is a thread that must not stand still, such
/// as the window's ([`set_waiting`]): that one is told [`Refused::Trying`] and asks again later.
///
/// That it worked or crashed is kept on disk until the file changes or [`forget_tries`], so only a plugin's very first
/// use needs a helper. The CLI trusts no kept answer ([`enable_for_cli`]) and loads only what its helper confirmed. Called outside
/// the registry lock: a full or partial rescan may have replaced the catalog since discovery, so the helper checks the
/// selected bundle directly.
pub(crate) fn first_use(desc: &mut Vst3Descriptor) -> Result<(), Refused> {
    let Some(config) = CONFIG.get() else { return Ok(()) };
    if config.confirm_first_load {
        let answer = try_in_helper(&config.exe, desc);
        return confirm_descriptor(desc, answer).map_err(Refused::Because);
    }
    match outcome_of_try(config, desc)? {
        Outcome::Found(_) => Ok(()),
        Outcome::Crashed(how) => {
            Err(Refused::Because(format!("it crashed when it was tried in a separate process ({how}); rescan plugins to try it again")))
        }
        Outcome::TimedOut => Err(Refused::Because(format!(
            "it did not start within {} s when it was tried in a separate process; rescan plugins to try it again",
            TIMEOUT.as_secs()
        ))),
        Outcome::NotStarted(why) if GATE.is_stopping() => Err(Refused::Because(why)),
        Outcome::Failed(why) | Outcome::NotStarted(why) => {
            log::warn!("VST3 plugin {} was not tried in a separate process first: {why}", desc.id);
            Ok(())
        }
    }
}

/// The tries made since the app started.
#[derive(Default)]
struct Tries {
    of: HashMap<(String, PathBuf), TryNow>,
    /// Numbers the tries, so one that was forgotten while it ran doesn't answer for the one after it.
    started: u64,
    /// How many have their helper: the others wait their turn, so a session full of plugins starts no more helpers at
    /// once than a scan does.
    running: usize,
    /// How many ended.
    ended: u64,
}

struct TryNow {
    number: u64,
    /// The file as it was when the try started.
    stamp: Option<Stamp>,
    /// `None` while the helper runs.
    outcome: Option<Outcome>,
}

static TRIES: LazyLock<Mutex<Tries>> = LazyLock::new(Mutex::default);
/// Told each time a try ends or is forgotten.
static TRY_ENDED: Condvar = Condvar::new();

thread_local! {
    static WAITS: Cell<bool> = const { Cell::new(true) };
}

/// Whether this thread waits for a plugin that is being tried; returns what it was. Every thread does until told otherwise.
pub(crate) fn set_waiting(on: bool) -> bool {
    WAITS.replace(on)
}

/// Whether this thread waits ([`set_waiting`]).
pub(crate) fn waits() -> bool {
    WAITS.get()
}

/// Whether a helper is trying plugin `id` now.
pub(crate) fn trying(id: &str) -> bool {
    lock_tries().of.iter().any(|((i, _), t)| i == id && t.outcome.is_none())
}

/// How many plugins are being tried now, and how many tries ended since the app started.
pub(crate) fn tries() -> (usize, u64) {
    let t = lock_tries();
    (t.of.values().filter(|t| t.outcome.is_none()).count(), t.ended)
}

fn lock_tries() -> MutexGuard<'static, Tries> {
    TRIES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How the try of `desc` went: the one kept on disk, or made since the app started, else a new one.
fn outcome_of_try(config: &'static Config, desc: &Vst3Descriptor) -> Result<Outcome, Refused> {
    let key = (desc.id.clone(), desc.path.clone());
    let mut now = stamp(&desc.path);
    let mut tries = lock_tries();
    loop {
        match tries.of.get(&key) {
            Some(TryNow { outcome: Some(outcome), stamp, .. }) if *stamp == now => return Ok(outcome.clone()),
            Some(TryNow { outcome: None, .. }) => {}
            _ => {
                tries.started += 1;
                let number = tries.started;
                if let Some(kept) = kept_try(config, desc, now) {
                    // Remembered: this is asked for every plugin on show.
                    tries.of.insert(key, TryNow { number, stamp: now, outcome: Some(kept.clone()) });
                    return Ok(kept);
                }
                let trial = desc.clone();
                let spawned = std::thread::Builder::new().name("vst3-try".into()).spawn(move || run_try(config, &trial, number));
                if let Err(e) = spawned {
                    return Ok(Outcome::NotStarted(format!("{NOT_STARTED} {e}")));
                }
                tries.of.insert(key.clone(), TryNow { number, stamp: now, outcome: None });
            }
        }
        if !WAITS.get() {
            return Err(Refused::Trying);
        }
        tries = TRY_ENDED.wait(tries).unwrap_or_else(PoisonError::into_inner);
        // The file may have been replaced during a long try: that one is tried too.
        now = stamp(&desc.path);
    }
}

/// What is kept on disk of an earlier try of `desc`, whose file is `now`.
fn kept_try(config: &Config, desc: &Vst3Descriptor, now: Option<Stamp>) -> Option<Outcome> {
    // A crash can be SoundCraft's doing, so another build tries again.
    let holds = |t: &Try| matches!(t.outcome, Outcome::Found(_)) || t.version == this_build(config);
    let same = |t: &Try| t.id == desc.id && t.path.0 == desc.path && Some(t.stamp) == now && holds(t);
    read_tries(&tries_file(config.cache.as_deref()?)).into_iter().find(same).map(|t| t.outcome)
}

/// Tells this build of SoundCraft from the others. Nightly builds share a version, so the app's own file counts too.
fn this_build(config: &Config) -> String {
    let file = stamp(&config.exe).map(|s| format!(" {}-{}", s.size, s.modified_ns)).unwrap_or_default();
    format!("{}{file}", env!("CARGO_PKG_VERSION"))
}

/// Try `number`, on its own thread: runs the helper, and keeps how it went unless the try was forgotten meanwhile.
fn run_try(config: &Config, desc: &Vst3Descriptor, number: u64) {
    log::info!("trying VST3 plugin {} in a separate process before its first use", desc.id);
    let mut tries = lock_tries();
    while tries.running >= workers() {
        tries = TRY_ENDED.wait(tries).unwrap_or_else(PoisonError::into_inner);
    }
    tries.running += 1;
    drop(tries);
    let outcome = try_in_helper(&config.exe, desc);
    // That it worked is all that is kept then (a descriptor's path may not be valid Unicode, which JSON can't hold).
    let kept = match &outcome {
        Outcome::Found(_) => Some(Outcome::Found(Vec::new())),
        Outcome::Crashed(how) => Some(Outcome::Crashed(how.clone())),
        // As for a scan, the plugin file may not be what has to change.
        Outcome::Failed(_) | Outcome::NotStarted(_) => None,
        // It may have been waiting for someone to answer a licence dialog.
        Outcome::TimedOut => None,
    };
    let mut tries = lock_tries();
    tries.running -= 1;
    tries.ended += 1;
    if let Some(t) = tries.of.get_mut(&(desc.id.clone(), desc.path.clone()))
        && t.number == number
    {
        if let (Some(cache), Some(stamp), Some(outcome)) = (&config.cache, t.stamp, kept) {
            let (id, path) = (desc.id.clone(), NativePath(desc.path.clone()));
            keep_try(&tries_file(cache), Try { id, path, stamp, version: this_build(config), outcome });
        }
        t.outcome = Some(outcome);
    }
    drop(tries);
    TRY_ENDED.notify_all();
}

/// How trying one plugin in a helper went ([`first_use`]).
#[derive(Debug, Serialize, Deserialize)]
struct Try {
    id: String,
    path: NativePath,
    stamp: Stamp,
    /// The SoundCraft version that tried it.
    version: String,
    outcome: Outcome,
}

/// Where the tries are kept: beside the scan cache.
fn tries_file(cache: &Path) -> PathBuf {
    let mut name = cache.file_stem().unwrap_or_default().to_owned();
    name.push("-tried.json");
    cache.with_file_name(name)
}

/// The tries kept in `file`: none when it isn't there or can't be read, so the plugins are tried again.
fn read_tries(file: &Path) -> Vec<Try> {
    std::fs::read_to_string(file).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

/// Keeps `new` in `file`, in place of an earlier try of the same plugin.
fn keep_try(file: &Path, new: Try) {
    let mut tries = read_tries(file);
    tries.retain(|t| t.id != new.id || t.path != new.path);
    tries.push(new);
    write_tries(file, &tries);
}

fn write_tries(file: &Path, tries: &[Try]) {
    match serde_json::to_string(tries) {
        Ok(text) => save(file, &text),
        Err(e) => log::warn!("cannot save the VST3 plugins tried: {e}"),
    }
}

/// Forgets how the tries of the plugins in `bundle` went, or of every plugin (a rescan was asked for): their next first
/// use tries them again.
pub(crate) fn forget_tries(bundle: Option<&Path>) {
    let mut tries = lock_tries();
    tries.of.retain(|(_, path), _| bundle.is_some_and(|b| path != b));
    TRY_ENDED.notify_all();
    if let Some(cache) = CONFIG.get().and_then(|c| c.cache.as_deref()) {
        forget_tries_in(&tries_file(cache), bundle);
    }
}

fn forget_tries_in(file: &Path, bundle: Option<&Path>) {
    let Some(bundle) = bundle else {
        if let Err(e) = std::fs::remove_file(file)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            log::warn!("removing {}: {e}", file.display());
            write_tries(file, &[]);
        }
        return;
    };
    let mut tries = read_tries(file);
    let before = tries.len();
    tries.retain(|t| t.path.0 != bundle);
    if tries.len() != before {
        write_tries(file, &tries);
    }
}

fn confirm_descriptor(desc: &mut Vst3Descriptor, answer: Outcome) -> Result<(), String> {
    let found = match answer {
        Outcome::Found(found) => found,
        Outcome::Failed(why) | Outcome::NotStarted(why) => return Err(why),
        Outcome::Crashed(why) => return Err(format!("plugin scanner crashed ({why})")),
        Outcome::TimedOut => return Err("plugin scanner timed out".into()),
    };
    *desc = found
        .into_iter()
        .find(|d| d.id == desc.id && d.path == desc.path)
        .ok_or_else(|| format!("the plugin scanner did not confirm {}", desc.id))?;
    Ok(())
}

/// Runs one helper on `bundle`.
fn scan_in_helper(exe: &Path, bundle: &Path) -> Outcome {
    let mut cmd = Command::new(exe);
    // Nothing is written to it: it closes when this process ends (`end_with_the_app`).
    cmd.arg(WORKER_ARG).arg(FORMAT).arg(bundle).arg(WATCH_ARG).stdin(Stdio::piped());
    run_helper(cmd, bundle)
}

/// Runs one helper that makes the plugin `desc` describes.
fn try_in_helper(exe: &Path, desc: &Vst3Descriptor) -> Outcome {
    let mut cmd = Command::new(exe);
    // Nothing is written to it: it closes when this process ends (`end_with_the_app`).
    cmd.arg(WORKER_ARG).arg(FORMAT).arg(TRY_ARG).arg(&desc.id).arg(&desc.path).stdin(Stdio::piped());
    run_helper(cmd, &desc.path)
}

/// Starts `cmd` (a helper for `bundle`) and waits for its answer. The answer counts as soon as
/// the helper has printed it, however the helper ends: a plugin that hangs or crashes in its own
/// module exit, after the scan is done, still costs nothing (that is logged, not hidden). With no
/// answer, a helper that exits is a crash and one that outlives [`TIMEOUT`] is killed.
fn run_helper(mut cmd: Command, bundle: &Path) -> Outcome {
    cmd.stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console window flashing up per file.
        cmd.creation_flags(0x0800_0000);
    }
    let Some(_live) = GATE.enter() else { return Outcome::NotStarted(format!("{NOT_STARTED} {QUITTING}")) };
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Outcome::NotStarted(format!("{NOT_STARTED} {e}")),
    };
    // Read on another thread, so a large shell plugin's answer can't fill the pipe and block the
    // helper. Never joined: it ends at end of file, at the answer or at the output limit.
    let (tx, rx) = mpsc::channel::<String>();
    let cancel = Arc::new(AtomicBool::new(false));
    let reader_cancel = Arc::clone(&cancel);
    let reader = child
        .stdout
        .take()
        .map(|out| std::thread::Builder::new().name("plugin-scan-read".into()).spawn(move || read_result(out, &tx, &reader_cancel)));
    if !matches!(reader, Some(Ok(_))) {
        stop(&mut child);
        return Outcome::NotStarted(format!("{NOT_STARTED} no output reader"));
    }
    // Whatever happens, the reader stops soon after this returns, even if a process the plugin
    // started keeps the pipe open.
    let _cancel_on_return = CancelOnDrop(cancel);
    let started = Instant::now();
    let mut answer: Option<(String, Instant)> = None;
    let mut exited: Option<ExitStatus> = None;
    loop {
        if GATE.is_stopping() {
            stop(&mut child);
            return Outcome::NotStarted(format!("{NOT_STARTED} {QUITTING}"));
        }
        if answer.is_none()
            && let Ok(a) = rx.try_recv()
        {
            answer = Some((a, Instant::now()));
        }
        if exited.is_none() {
            match child.try_wait() {
                Ok(s) => exited = s,
                Err(e) => {
                    stop(&mut child);
                    return Outcome::Crashed(format!("lost the plugin scanner: {e}"));
                }
            }
        }
        match (&answer, exited) {
            (Some((a, _)), Some(status)) => {
                if !status.success() {
                    log::warn!(
                        "VST3 plugin {} answered the scan, then ended abnormally ({}); its answer is used",
                        bundle.display(),
                        describe(status)
                    );
                }
                return decode(a, Some(status), bundle);
            }
            (Some((a, at)), None) if at.elapsed() >= EXIT_GRACE => {
                log::warn!(
                    "VST3 plugin {} answered the scan but did not exit within {} s; stopped, its answer is used",
                    bundle.display(),
                    EXIT_GRACE.as_secs()
                );
                stop(&mut child);
                return decode(a, None, bundle);
            }
            (None, Some(status)) => {
                // The helper is gone; its answer may still be on its way through the reader.
                return match rx.recv_timeout(READ_GRACE) {
                    Ok(a) => decode(&a, Some(status), bundle),
                    Err(_) => Outcome::Crashed(describe(status)),
                };
            }
            (None, None) if started.elapsed() >= TIMEOUT => {
                stop(&mut child);
                return Outcome::TimedOut;
            }
            _ => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// How often a running scan saves what it read so far.
const SAVE_EVERY: Duration = Duration::from_secs(2);

/// Saves what a scan read so far into the cache at `path`, beside the entries it holds for the other files, so an app that is
/// killed during a long scan reads only the rest again at its next start. `read` is in the order the helpers ended. Crashes since
/// the last file that was read well are left out: when the computer shuts down, the helpers may be ended before the app, and
/// that says nothing about their plugins. Files in `read` whose new outcome is not written drop any old entry on disk so a
/// killed rescan never leaves a stale answer behind.
fn save_so_far(path: &Path, read: &[(usize, Outcome)], bundles: &[PathBuf], stamps: &[Option<Stamp>]) {
    let mut entries = read_cache(path);
    for (i, _) in read {
        if let Some(bundle) = bundles.get(*i) {
            entries.remove(bundle);
        }
    }
    let sure = read.iter().rposition(|(_, o)| matches!(o, Outcome::Found(_))).map_or(0, |last| last.saturating_add(1));
    for (i, outcome) in read.iter().take(sure).filter(|(_, o)| o.is_kept()) {
        if let (Some(bundle), Some(Some(stamp))) = (bundles.get(*i), stamps.get(*i)) {
            entries.insert(bundle.clone(), CacheEntry { path: NativePath(bundle.clone()), stamp: *stamp, outcome: outcome.clone() });
        }
    }
    write_cache(path, entries.into_values().collect());
}

/// Shared state between scan workers and the periodic cache-save timer thread.
struct SaveState {
    read: Vec<(usize, Outcome)>,
    saved: usize,
    done: bool,
}

/// Marks the periodic save timer stopped and wakes it when dropped, even if the scope unwinds.
struct StopTimer<'a> {
    state: &'a Mutex<SaveState>,
    wake: &'a Condvar,
}

impl Drop for StopTimer<'_> {
    fn drop(&mut self) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).done = true;
        self.wake.notify_all();
    }
}

/// Calls `save` with newly finished results at most once per `every` until `state.done` is set,
/// so results completing shortly before workers stall on hanging plugins still reach disk promptly.
fn run_save_timer(every: Duration, state: &Mutex<SaveState>, wake: &Condvar, mut save: impl FnMut(&[(usize, Outcome)])) {
    let mut last = Instant::now();
    loop {
        let snapshot = {
            let mut st = state.lock().unwrap_or_else(PoisonError::into_inner);
            loop {
                if st.done {
                    return;
                }
                if st.read.len() == st.saved {
                    st = wake.wait(st).unwrap_or_else(PoisonError::into_inner);
                    continue;
                }
                let elapsed = last.elapsed();
                if elapsed >= every {
                    st.saved = st.read.len();
                    break st.read.clone();
                }
                let (next, _) = wake.wait_timeout(st, every.saturating_sub(elapsed)).unwrap_or_else(PoisonError::into_inner);
                st = next;
            }
        };
        save(&snapshot);
        last = Instant::now();
    }
}

/// How a scan uses the cache on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CacheUse {
    /// Use what is cached for unchanged files, and save the results.
    ReadWrite,
    /// Ignore what is cached, and save the fresh results (a rescan).
    WriteOnly,
    /// Neither read nor write the cache (a scan of given folders, which leaves the cache alone).
    None,
    /// Use what is cached for unchanged files, and save these files' results, keeping every other file's entry (a
    /// scan of some of the files: the new and changed ones, or those within reach).
    Update,
    /// Ignore what is cached for these files, and save their fresh results, keeping every other file's entry (one
    /// file read again).
    Refresh,
}

/// What a scan's message begins with when the scanner couldn't start a helper for a file.
const NOT_STARTED: &str = "cannot start the plugin scanner:";
/// Why a helper was not started, or was stopped, once the app is quitting.
const QUITTING: &str = "the app is quitting";

/// Is `why`, a failure kept for a file, one of a helper that could not be started? That is not the plugin's doing,
/// so a later scan reads the file again.
pub(crate) fn failed_to_start(why: &str) -> bool {
    why.contains(NOT_STARTED)
}

/// Scans `bundles` in helpers (or from the cache): what each holds, or why it wasn't read, in file order. Needs
/// [`enable`].
pub(crate) fn scan_each(bundles: &[PathBuf], cache_use: CacheUse) -> Vec<Result<Vec<Vst3Descriptor>, String>> {
    let Some(config) = CONFIG.get() else {
        return bundles.iter().map(|_| Err("the plugin scan helpers are off".into())).collect();
    };
    // Nothing to read (a scan for new plugins that found none): no worker starts, and the cache on disk is left as it is.
    if bundles.is_empty() {
        return Vec::new();
    }
    // A test may have just stored a progress value in these same counters. Held across the worker
    // threads below: they advance the counters, they do not take this lock.
    #[cfg(test)]
    let _hold = hold_progress();
    let started = Instant::now();
    start_progress(bundles.len());
    let cache = match (&config.cache, cache_use) {
        (Some(p), CacheUse::ReadWrite | CacheUse::Update) => read_cache(p),
        _ => HashMap::new(),
    };
    let stamps: Vec<Option<Stamp>> = bundles.iter().map(|b| stamp(b)).collect();
    let (mut outcomes, todo) = from_cache(bundles, &cache, &stamps);
    let cached = bundles.len().saturating_sub(todo.len());
    for _ in 0..cached {
        step_progress();
    }
    // No worker for a scan the cache answers whole.
    let workers = workers().min(todo.len());
    let next = AtomicUsize::new(0);
    let state = Mutex::new(SaveState { read: Vec::new(), saved: 0, done: false });
    let wake = Condvar::new();
    let cache_path = config.cache.as_deref().filter(|_| cache_use != CacheUse::None && workers > 0);
    std::thread::scope(|s| {
        let timer = cache_path.and_then(|path| {
            std::thread::Builder::new()
                .name("plugin-scan-save".into())
                .spawn_scoped(s, || {
                    run_save_timer(SAVE_EVERY, &state, &wake, |read| save_so_far(path, read, bundles, &stamps));
                })
                .ok()
        });
        let stop_timer = StopTimer { state: &state, wake: &wake };
        let work = || {
            while let Some(&i) = todo.get(next.fetch_add(1, Ordering::Relaxed)) {
                // Quitting: leave the rest unread rather than log each file as not started.
                if GATE.is_stopping() {
                    break;
                }
                let Some(bundle) = bundles.get(i) else { break };
                let t = Instant::now();
                let o = scan_in_helper(&config.exe, bundle);
                let took = t.elapsed();
                if took >= crate::registry::SLOW_LOAD {
                    log::warn!("VST3 plugin {} took {:.1} s to scan", bundle.display(), took.as_secs_f64());
                }
                state.lock().unwrap_or_else(PoisonError::into_inner).read.push((i, o));
                step_progress();
                wake.notify_one();
            }
        };
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            match std::thread::Builder::new().name("plugin-scan".into()).spawn_scoped(s, work) {
                Ok(handle) => handles.push(handle),
                // No thread to be had: do the rest here.
                Err(_) => work(),
            }
        }
        for handle in handles {
            let _ = handle.join();
        }
        drop(stop_timer);
        if let Some(handle) = timer {
            let _ = handle.join();
        }
    });
    for (i, o) in state.into_inner().unwrap_or_else(PoisonError::into_inner).read {
        if let Some(slot) = outcomes.get_mut(i) {
            *slot = Some(o);
        }
    }
    let mut found = 0usize;
    let mut results = Vec::with_capacity(bundles.len());
    let mut entries = Vec::new();
    let unread = left_unread(bundles, &outcomes);
    let (mut failed, mut crashed) = (0usize, 0usize);
    for ((bundle, outcome), stamp) in bundles.iter().zip(outcomes).zip(stamps) {
        let Some(outcome) = outcome else {
            results.push(Err(format!("{} was not scanned", bundle.display())));
            continue;
        };
        match &outcome {
            Outcome::Found(ds) => {
                found = found.saturating_add(ds.len());
                results.push(Ok(ds.clone()));
            }
            Outcome::Failed(e) => {
                failed = failed.saturating_add(1);
                log::warn!("{e}");
                results.push(Err(e.clone()));
            }

            Outcome::Crashed(how) => {
                crashed = crashed.saturating_add(1);
                let why =
                    format!("VST3 plugin {} crashed the plugin scanner ({how}); skipped until it changes or plugins are rescanned", bundle.display());
                log::warn!("{why}");
                results.push(Err(why));
            }
            Outcome::NotStarted(e) => {
                failed = failed.saturating_add(1);
                let why = format!("VST3 plugin {} was not scanned: {e}", bundle.display());
                log::warn!("{why}");
                results.push(Err(why));
                continue;
            }
            Outcome::TimedOut => {
                crashed = crashed.saturating_add(1);
                let why = format!(
                    "VST3 plugin {} did not finish loading within {} s and was skipped until it changes or plugins are rescanned",
                    bundle.display(),
                    TIMEOUT.as_secs()
                );
                log::warn!("{why}");
                results.push(Err(why));
            }
        }
        if !outcome.is_kept() {
            continue;
        }
        if let Some(stamp) = stamp {
            entries.push(CacheEntry { path: NativePath(bundle.clone()), stamp, outcome });
        }
    }
    if let Some(p) = &config.cache {
        match cache_use {
            CacheUse::None => {}
            // Some of the files, all answered by the cache: it is as it should be already.
            CacheUse::Update if todo.is_empty() => {}
            CacheUse::ReadWrite | CacheUse::WriteOnly if unread.is_empty() => write_cache(p, entries),
            CacheUse::ReadWrite | CacheUse::WriteOnly | CacheUse::Update | CacheUse::Refresh => {
                let whole = matches!(cache_use, CacheUse::ReadWrite | CacheUse::WriteOnly);
                write_cache(p, kept_entries(read_cache(p), bundles, &unread, whole).into_iter().chain(entries).collect());
            }
        }
    }
    log::info!(
        "VST3 scan: {} plugins from {} files ({} from the cache, {failed} failed, {crashed} crashed or hung) in {:.1} s",
        found,
        bundles.len(),
        cached,
        started.elapsed().as_secs_f64()
    );
    results
}

/// The files a scan didn't get to, as the app is quitting. One whose helper couldn't start for another reason isn't
/// among them: an old answer kept for it (a crash, say) would stop later scans from reading the file again.
fn left_unread<'a>(bundles: &'a [PathBuf], outcomes: &[Option<Outcome>]) -> HashSet<&'a PathBuf> {
    let unread = |o: &Option<Outcome>| match o {
        None => true,
        Some(Outcome::NotStarted(why)) => why.ends_with(QUITTING),
        Some(_) => false,
    };
    bundles.iter().zip(outcomes).filter(|(_, o)| unread(o)).map(|(b, _)| b).collect()
}

/// The entries on disk that stay after a scan of `bundles`: those of the files it left `unread` (the app quit, say), so
/// the next start doesn't read them all again, and, unless the scan took in the `whole` of the folders, every other file's.
fn kept_entries(on_disk: HashMap<PathBuf, CacheEntry>, bundles: &[PathBuf], unread: &HashSet<&PathBuf>, whole: bool) -> Vec<CacheEntry> {
    let answered: HashSet<&PathBuf> = bundles.iter().filter(|b| !unread.contains(b)).collect();
    on_disk.into_iter().filter(|(p, _)| unread.contains(p) || !(whole || answered.contains(p))).map(|(_, e)| e).collect()
}

/// The answers the cache holds for `bundles` (a file unchanged since: the same stamp), by position, and the positions
/// of the files it doesn't answer, which must be read.
fn from_cache(bundles: &[PathBuf], cache: &HashMap<PathBuf, CacheEntry>, stamps: &[Option<Stamp>]) -> (Vec<Option<Outcome>>, Vec<usize>) {
    let mut outcomes: Vec<Option<Outcome>> = vec![None; bundles.len()];
    let mut todo = Vec::new();
    for (i, b) in bundles.iter().enumerate() {
        match (cache.get(b), stamps.get(i).copied().flatten()) {
            (Some(e), Some(s)) if e.stamp == s => {
                if let Some(slot) = outcomes.get_mut(i) {
                    *slot = Some(e.outcome.clone().for_bundle(b));
                }
            }
            _ => todo.push(i),
        }
    }
    (outcomes, todo)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn descriptor(id: &str, path: &Path) -> Vst3Descriptor {
        Vst3Descriptor {
            id: id.into(),
            class_id: id.into(),
            sdk_version: String::new(),
            sub_categories: Vec::new(),
            name: id.into(),
            vendor: String::new(),
            version: String::new(),
            category: soundcraft_dsp::Category::Other,
            is_instrument: false,
            path: path.to_path_buf(),
        }
    }

    /// A quit refuses new helpers, waits for a running one to be gone, and gives up at its limit.
    /// Uses its own gate: the process-wide one has no way back.
    #[test]
    fn a_quit_refuses_new_helpers_and_waits_for_the_running_ones() {
        let gate = Gate::new();
        let running = gate.enter().expect("a helper starts before the quit");
        assert!(!gate.stop(Duration::ZERO), "a helper still running at the limit is reported");
        assert!(gate.is_stopping());
        assert!(gate.enter().is_none(), "no helper starts once the quit began");
        assert_eq!(gate.live.load(Ordering::SeqCst), 1, "the refused one is not counted");
        drop(running);
        assert!(gate.stop(Duration::ZERO), "nothing is left to wait for");
    }

    #[test]
    fn first_load_requires_the_requested_id_in_the_selected_bundle_and_uses_its_fresh_metadata() {
        let bundle = Path::new("Selected.vst3");
        let mut listed = descriptor("wanted", bundle);
        let other = descriptor("wanted", Path::new("Other.vst3"));
        let sibling = descriptor("another", bundle);
        assert!(confirm_descriptor(&mut listed, Outcome::Found(vec![other, sibling.clone()])).is_err());
        assert!(confirm_descriptor(&mut listed, Outcome::TimedOut).is_err());
        let mut fresh = descriptor("wanted", bundle);
        fresh.name = "Current".into();
        assert!(confirm_descriptor(&mut listed, Outcome::Found(vec![sibling, fresh.clone()])).is_ok());
        assert_eq!(listed, fresh);
    }

    #[test]
    fn a_cache_hit_binds_every_descriptor_to_the_discovered_bundle() {
        // A native bundle path must survive even if a JSON descriptor cannot spell it.
        #[cfg(unix)]
        let bundle = {
            use std::os::unix::ffi::OsStrExt;
            PathBuf::from(std::ffi::OsStr::from_bytes(b"scanned/\xff/Bundle.vst3"))
        };
        #[cfg(not(unix))]
        let bundle = PathBuf::from("scanned/Bundle.vst3");
        let stamp = Stamp { size: 5, modified_ns: 7 };
        let outcome = Outcome::Found(vec![descriptor("first", &bundle), descriptor("second", Path::new("elsewhere/Other.vst3"))]);
        let entry = CacheEntry { path: NativePath(bundle.clone()), stamp, outcome };
        let cache = HashMap::from([(bundle.clone(), entry)]);
        let (hits, todo) = from_cache(std::slice::from_ref(&bundle), &cache, &[Some(stamp)]);
        assert!(todo.is_empty());
        let expected = vec![descriptor("first", &bundle), descriptor("second", &bundle)];
        assert!(matches!(&hits[..], [Some(Outcome::Found(ds))] if ds == &expected), "{hits:?}");
        let (hits, todo) = from_cache(&[bundle], &cache, &[Some(Stamp { size: 6, ..stamp })]);
        assert!(matches!(&hits[..], [None]) && todo == [0]);
    }

    /// A file the cache answers (unchanged since) is not read again; one it doesn't is.
    #[test]
    fn a_file_the_cache_answers_is_not_read() {
        let dir = std::env::temp_dir().join(format!("sc-cache-split-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (known, new) = (dir.join("known.bin"), dir.join("new.bin"));
        std::fs::write(&known, b"x").unwrap();
        std::fs::write(&new, b"y").unwrap();
        let bundles = vec![known.clone(), new];
        let stamps: Vec<Option<Stamp>> = bundles.iter().map(|b| stamp(b)).collect();
        let entry = CacheEntry { path: NativePath(known.clone()), stamp: stamps[0].unwrap(), outcome: Outcome::Found(Vec::new()) };
        let cache: HashMap<PathBuf, CacheEntry> = [(known, entry)].into_iter().collect();
        let (outcomes, todo) = from_cache(&bundles, &cache, &stamps);
        assert_eq!(todo, vec![1], "only the file the cache doesn't answer is read");
        assert!(outcomes[0].is_some() && outcomes[1].is_none());
        let (_, todo) = from_cache(&bundles[..1], &cache, &stamps[..1]);
        assert!(todo.is_empty(), "a scan the cache answers reads nothing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What a running scan saves holds the files it read, a crash included, beside the ones it didn't get to. A clean
    /// refusal isn't kept, as at a scan's end.
    #[test]
    fn a_running_scan_saves_what_it_read_beside_the_rest() {
        let dir = std::env::temp_dir().join(format!("soundcraft-vst3-running-scan-{}", std::process::id()));
        let cache = dir.join("cache.json");
        let bundles: Vec<PathBuf> = ["read", "unread", "crashed", "refused"].map(PathBuf::from).to_vec();
        let stamps = vec![Some(Stamp { size: 1, modified_ns: 2 }); bundles.len()];
        let found = |id: &str, i: usize| Outcome::Found(vec![descriptor(id, &bundles[i])]);
        save_so_far(&cache, &[(0, found("old", 0)), (1, found("kept", 1))], &bundles, &stamps);
        let read = [(2, Outcome::Crashed("signal 11".into())), (3, Outcome::Failed("no library".into())), (0, found("new", 0))];
        save_so_far(&cache, &read[..2], &bundles, &stamps);
        assert_eq!(read_cache(&cache).len(), 2, "a crash with nothing read well after it may be the computer shutting down");
        save_so_far(&cache, &read, &bundles, &stamps);
        let (outcomes, todo) = from_cache(&bundles, &read_cache(&cache), &stamps);
        let id = |i: usize| matches!(&outcomes[i], Some(Outcome::Found(d)) if d[0].name == ["new", "kept"][i]);
        assert!(id(0) && id(1), "{outcomes:?}");
        assert!(matches!(outcomes[2], Some(Outcome::Crashed(_))), "{outcomes:?}");
        assert_eq!(todo, [3], "only the refused file is read again");
        // Rescanning files that already had entries drops them if the new outcome is refused (even before `sure`) or past `sure`.
        let rescan = [(1, Outcome::Failed("missing lib".into())), (2, found("rebuilt", 2)), (0, Outcome::Crashed("signal 6".into()))];
        save_so_far(&cache, &rescan, &bundles, &stamps);
        let (outcomes, todo) = from_cache(&bundles, &read_cache(&cache), &stamps);
        assert!(matches!(&outcomes[2], Some(Outcome::Found(d)) if d[0].name == "rebuilt"), "{outcomes:?}");
        assert_eq!(todo, [0, 1, 3], "old entries for files read again without a kept result are removed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Results pushed shortly before workers stall on hanging plugins still flush on the timer,
    /// and finishing wakes the timer immediately without stalling for another interval.
    #[test]
    fn a_running_scan_flushes_on_the_timer_when_workers_stall() {
        let state = Mutex::new(SaveState { read: Vec::new(), saved: 0, done: false });
        let wake = Condvar::new();
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|s| {
            s.spawn(|| {
                run_save_timer(Duration::from_millis(50), &state, &wake, |read| {
                    let _ = tx.send(read.len());
                });
            });
            state.lock().unwrap_or_else(PoisonError::into_inner).read.push((0, Outcome::Found(Vec::new())));
            wake.notify_one();
            assert_eq!(rx.recv_timeout(Duration::from_secs(2)), Ok(1));
            state.lock().unwrap_or_else(PoisonError::into_inner).read.push((1, Outcome::Found(Vec::new())));
            wake.notify_one();
            assert_eq!(rx.recv_timeout(Duration::from_secs(2)), Ok(2));
            state.lock().unwrap_or_else(PoisonError::into_inner).done = true;
            wake.notify_all();
        });
        let stopped = Instant::now();
        let state = Mutex::new(SaveState { read: Vec::new(), saved: 0, done: false });
        let wake = Condvar::new();
        std::thread::scope(|s| {
            s.spawn(|| run_save_timer(Duration::from_secs(30), &state, &wake, |_| {}));
            state.lock().unwrap_or_else(PoisonError::into_inner).read.push((0, Outcome::Found(Vec::new())));
            wake.notify_one();
            state.lock().unwrap_or_else(PoisonError::into_inner).done = true;
            wake.notify_all();
        });
        assert!(stopped.elapsed() < Duration::from_secs(5), "timer stalled shutdown: {:?}", stopped.elapsed());
    }

    /// A scan of every file cut short by a quit keeps what the cache held for the files it didn't get to.
    #[test]
    fn a_scan_cut_short_keeps_the_answers_of_the_files_it_left_unread() {
        let [read, unread, gone, other] = ["read", "unread", "gone", "other"].map(|n| PathBuf::from(format!("{n}.vst3")));
        let on_disk = || -> HashMap<PathBuf, CacheEntry> {
            let entry =
                |p: &PathBuf| CacheEntry { path: NativePath(p.clone()), stamp: Stamp { size: 1, modified_ns: 2 }, outcome: Outcome::TimedOut };
            [&read, &unread, &gone, &other].into_iter().map(|p| (p.clone(), entry(p))).collect()
        };
        let kept = |bundles: &[PathBuf], whole| {
            let mut kept: Vec<PathBuf> = kept_entries(on_disk(), bundles, &HashSet::from([&unread]), whole).into_iter().map(|e| e.path.0).collect();
            kept.sort();
            kept
        };
        let bundles = [read.clone(), unread.clone()];
        assert_eq!(kept(&bundles, true), std::slice::from_ref(&unread), "a file no longer there goes");
        assert_eq!(kept(&bundles, false), [gone.clone(), other.clone(), unread.clone()], "a scan of some files keeps the others");
    }

    /// A plugin that crashed once is read again after a rescan whose helper couldn't start: its old answer goes. Only a
    /// quit keeps the answers of the files the scan didn't get to.
    #[test]
    fn a_helper_that_could_not_start_leaves_no_old_answer() {
        let bundles = ["read", "no-helper", "stopped", "skipped"].map(|n| PathBuf::from(format!("{n}.vst3")));
        let on_disk: HashMap<PathBuf, CacheEntry> = bundles
            .iter()
            .map(|p| {
                let outcome = Outcome::Crashed("signal 11".into());
                (p.clone(), CacheEntry { path: NativePath(p.clone()), stamp: Stamp { size: 1, modified_ns: 2 }, outcome })
            })
            .collect();
        let not_started = |why: &str| Some(Outcome::NotStarted(format!("{NOT_STARTED} {why}")));
        let outcomes = [Some(Outcome::Found(Vec::new())), not_started("no such file"), not_started(QUITTING), None];
        let mut kept: Vec<PathBuf> = kept_entries(on_disk, &bundles, &left_unread(&bundles, &outcomes), true).into_iter().map(|e| e.path.0).collect();
        kept.sort();
        assert_eq!(kept, [bundles[3].clone(), bundles[2].clone()]);
    }

    #[test]
    fn reading_one_file_again_forgets_the_tries_of_its_plugins_only() {
        let d = std::env::temp_dir().join(format!("soundcraft-vst3-tries-{}", std::process::id()));
        let file = d.join("vst3-tried.json");
        for name in ["a", "b"] {
            let stamp = Stamp { size: 1, modified_ns: 2 };
            let outcome = Outcome::Crashed("signal".into());
            keep_try(&file, Try { id: name.into(), path: NativePath(name.into()), stamp, version: String::new(), outcome });
        }
        forget_tries_in(&file, Some(Path::new("a")));
        let left: Vec<String> = read_tries(&file).into_iter().map(|t| t.id).collect();
        assert_eq!(left, ["b"]);
        forget_tries_in(&file, None);
        assert!(read_tries(&file).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn worker_main_ignores_other_arguments() {
        assert_eq!(worker_main(&[]), None);
        assert_eq!(worker_main(&["--demo".into()]), None);
        assert_eq!(worker_main(&[WORKER_ARG.into(), "clap".into(), "x.clap".into()]), None);
        assert_eq!(worker_main(&[WORKER_ARG.into(), FORMAT.into()]), None);
    }

    #[test]
    fn outcomes_round_trip_through_the_cache_format() {
        let entries = vec![
            CacheEntry {
                path: NativePath("a.vst3".into()),
                stamp: Stamp { size: 1, modified_ns: 2 },
                outcome: Outcome::Crashed("exit code 0xC0000005".into()),
            },
            CacheEntry { path: NativePath("b.vst3".into()), stamp: Stamp { size: 3, modified_ns: 4 }, outcome: Outcome::TimedOut },
            CacheEntry { path: NativePath("c.vst3".into()), stamp: Stamp { size: 5, modified_ns: 6 }, outcome: Outcome::Found(Vec::new()) },
        ];
        let d = std::env::temp_dir().join(format!("soundcraft-vst3-cache-{}", std::process::id()));
        let file = d.join("vst3-scan.json");
        write_cache(&file, entries);
        let back = read_cache(&file);
        assert_eq!(back.len(), 3);
        assert!(matches!(back.get(Path::new("a.vst3")).map(|e| &e.outcome), Some(Outcome::Crashed(_))));
        assert!(matches!(back.get(Path::new("b.vst3")).map(|e| &e.outcome), Some(Outcome::TimedOut)));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_damaged_or_older_cache_is_ignored() {
        let d = std::env::temp_dir().join(format!("soundcraft-vst3-badcache-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let file = d.join("vst3-scan.json");
        std::fs::write(&file, "{not json").unwrap();
        assert!(read_cache(&file).is_empty());
        std::fs::write(&file, r#"{"version":0,"entries":[]}"#).unwrap();
        assert!(read_cache(&file).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_helper_that_never_answers_is_reported_as_crashed() {
        // Any program that ignores our arguments and prints no result line stands in for a
        // helper killed by its plugin.
        let exe = if cfg!(windows) { PathBuf::from("C:\\Windows\\System32\\whoami.exe") } else { PathBuf::from("/bin/true") };
        if !exe.exists() {
            return;
        }
        assert!(matches!(scan_in_helper(&exe, Path::new("x.vst3")), Outcome::Crashed(_)));
    }

    /// A `sh` helper that runs `script`, for the helper-process tests.
    #[cfg(unix)]
    fn sh(script: &str) -> Outcome {
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg(script);
        run_helper(cmd, Path::new("x.vst3"))
    }

    #[cfg(unix)]
    #[test]
    fn an_answer_is_used_while_another_process_still_holds_the_pipe_open() {
        // The helper answers and exits; a process it started (a licence agent) keeps its output open.
        let outcome = sh(r#"sleep 8 & echo 'SOUNDCRAFT-PLUGIN-SCAN {"found":[]}'"#);
        assert!(matches!(outcome, Outcome::Found(ref d) if d.is_empty()), "{outcome:?}");
    }

    #[cfg(unix)]
    #[test]
    fn an_answer_after_other_output_is_found() {
        let outcome = sh(r#"echo noise; printf 'partial'; echo; echo 'SOUNDCRAFT-PLUGIN-SCAN {"failed":"nope"}'; echo after"#);
        assert!(matches!(outcome, Outcome::Failed(ref why) if why == "nope"), "{outcome:?}");
    }

    #[cfg(unix)]
    #[test]
    fn output_without_end_or_answer_is_cut_off_and_reported_as_crashed() {
        // Endless output with no newline: read up to the limit, never kept, and no answer.
        let outcome = sh("yes | tr -d '\\n'");
        assert!(matches!(outcome, Outcome::Crashed(_)), "{outcome:?}");
    }

    #[cfg(unix)]
    #[test]
    fn an_answer_counts_even_when_the_helper_then_fails() {
        let outcome = sh(r#"echo 'SOUNDCRAFT-PLUGIN-SCAN {"found":[]}'; exit 3"#);
        assert!(matches!(outcome, Outcome::Found(_)), "{outcome:?}");
    }

    #[cfg(unix)]
    #[test]
    fn an_answer_glued_to_unterminated_plugin_output_is_found() {
        let outcome = sh(r#"printf 'noise'; echo 'SOUNDCRAFT-PLUGIN-SCAN {"found":[]}'"#);
        assert!(matches!(outcome, Outcome::Found(_)), "{outcome:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_reader_whose_helper_gave_no_answer_stops_even_if_the_pipe_stays_open() {
        let before = reader_threads();
        // The helper exits without answering; a process it started keeps its output open for a while.
        let outcome = sh("sleep 30 & exit 0");
        assert!(matches!(outcome, Outcome::Crashed(_)), "{outcome:?}");
        let until = Instant::now() + Duration::from_secs(3);
        while reader_threads() > before && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(reader_threads() <= before, "the reader thread is still waiting on the pipe");
        // And the answer case still returns promptly while the pipe is held.
        let t = Instant::now();
        let outcome = sh(r#"sleep 6 & echo 'SOUNDCRAFT-PLUGIN-SCAN {"found":[]}'"#);
        assert!(matches!(outcome, Outcome::Found(_)), "{outcome:?}");
        assert!(t.elapsed() < Duration::from_secs(4));
    }

    #[cfg(target_os = "linux")]
    fn reader_threads() -> usize {
        std::fs::read_dir("/proc/self/task")
            .map(|tasks| {
                tasks.flatten().filter(|t| std::fs::read_to_string(t.path().join("comm")).is_ok_and(|n| n.trim() == "plugin-scan-rea")).count()
            })
            .unwrap_or(0)
    }

    #[cfg(all(unix, not(target_os = "linux")))]
    fn reader_threads() -> usize {
        0
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn a_plugin_at_a_path_that_is_not_unicode_survives_the_cache() {
        #[cfg(unix)]
        let odd = PathBuf::from(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(b"/plugins/\xff\xfe/Odd.vst3".to_vec()));
        #[cfg(windows)]
        let odd = PathBuf::from(<std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(&[0x43, 0x3a, 0x5c, 0xd800]));
        let plain = PathBuf::from("Plain.vst3");
        let stamp = Stamp { size: 1, modified_ns: 2 };
        let entry = |p: &PathBuf| CacheEntry { path: NativePath(p.clone()), stamp, outcome: Outcome::Found(vec![descriptor("id", p)]) };
        let d = std::env::temp_dir().join(format!("soundcraft-vst3-oddpath-{}", std::process::id()));
        let file = d.join("scan.json");
        write_cache(&file, vec![entry(&odd), entry(&plain)]);
        let bundles = [odd, plain];
        let (hits, todo) = from_cache(&bundles, &read_cache(&file), &[Some(stamp); 2]);
        assert!(todo.is_empty(), "not cached: {todo:?}");
        for (hit, bundle) in hits.iter().zip(&bundles) {
            assert!(matches!(hit, Some(Outcome::Found(ds)) if ds == &[descriptor("id", bundle)]), "{hit:?}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A virus scanner or a backup can hold the cache for a moment, and Windows refuses to replace a held file.
    #[cfg(windows)]
    #[test]
    fn a_cache_another_program_holds_for_a_moment_is_still_saved() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        let d = std::env::temp_dir().join(format!("soundcraft-vst3-heldcache-{}", std::process::id()));
        let file = d.join("scan.json");
        write_cache(&file, Vec::new());
        let held = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(&file).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(60));
            drop(held);
        });
        let entry = CacheEntry { path: NativePath("a.vst3".into()), stamp: Stamp { size: 1, modified_ns: 2 }, outcome: Outcome::Found(Vec::new()) };
        write_cache(&file, vec![entry]);
        release.join().unwrap();
        assert_eq!(read_cache(&file).len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A cache this account can't write (left by a run with another account) is replaced, as a plain rename did.
    #[test]
    fn a_cache_that_is_read_only_is_replaced() {
        let d = std::env::temp_dir().join(format!("soundcraft-vst3-readonlycache-{}", std::process::id()));
        let file = d.join("scan.json");
        write_cache(&file, Vec::new());
        let mut permissions = std::fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&file, permissions).unwrap();
        let entry = CacheEntry { path: NativePath("a.vst3".into()), stamp: Stamp { size: 1, modified_ns: 2 }, outcome: Outcome::Found(Vec::new()) };
        write_cache(&file, vec![entry]);
        assert_eq!(read_cache(&file).len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cache_writes_use_a_temporary_file_of_their_own_and_leave_none_behind() {
        let d = std::env::temp_dir().join(format!("soundcraft-vst3-tmpname-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let file = d.join("scan.json");
        std::fs::write(d.join("scan.json.tmp"), "someone else's half-written file").ok();
        write_cache(
            &file,
            vec![CacheEntry { path: NativePath("a.vst3".into()), stamp: Stamp { size: 1, modified_ns: 2 }, outcome: Outcome::TimedOut }],
        );
        assert_eq!(read_cache(&file).len(), 1);
        let left: Vec<_> = std::fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert!(left.iter().all(|n| n == "scan.json" || n == "scan.json.tmp"), "{left:?}");
        assert_eq!(std::fs::read_to_string(d.join("scan.json.tmp")).unwrap(), "someone else's half-written file");
        let _ = std::fs::remove_dir_all(&d);
    }
}
