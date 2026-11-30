use super::{
    AtomicBool, AtomicPtr, AtomicU64, CLAP_EXT_GUI, CLAP_EXT_LATENCY, CLAP_EXT_LOG, CLAP_EXT_PARAMS, CLAP_EXT_STATE, CLAP_LOG_ERROR, CLAP_LOG_FATAL,
    CLAP_LOG_WARNING, CStr, EDIT_CAP, Mutex, Ordering, c_char, c_void, clap_host, clap_host_gui, clap_host_latency, clap_host_log, clap_host_params,
    clap_host_state, clap_id, clap_log_severity, clap_param_clear_flags, clap_param_rescan_flags, read_cstr,
};
#[cfg(all(unix, not(target_os = "macos")))]
use super::{CLAP_EXT_POSIX_FD_SUPPORT, CLAP_EXT_TIMER_SUPPORT, clap_host_posix_fd_support, clap_host_timer_support};

// ---- host side -----------------------------------------------------------------------------

pub(crate) const GUI_RESIZE_EXACT: u64 = 1 << 63;

/// Flags the plugin raises through the host callbacks (any thread).
pub(crate) struct HostState {
    pub restart: AtomicBool,
    pub process: AtomicBool,
    pub callback: AtomicBool,
    pub latency_changed: AtomicBool,
    pub params_rescan: AtomicBool,
    /// `clap_host_state.mark_dirty`.
    pub dirty: AtomicBool,
    /// `clap_host_gui` requests, serviced by the editor's `idle` on the main thread.
    pub gui_closed: AtomicBool,
    pub gui_destroyed: AtomicBool,
    pub gui_show: AtomicBool,
    pub gui_hide: AtomicBool,
    /// A size an embedded editor asked for (`width << 32 | height`, with `GUI_RESIZE_EXACT` set
    /// when the main thread already accepted that exact size; 0 = none pending).
    pub gui_resize: AtomicU64,
    pub gui_window: AtomicPtr<c_void>,
    /// An embedded editor's host window exists and `idle` can resize it. A floating editor's
    /// window belongs to the plugin, which resizes it itself — `request_resize` is refused.
    pub gui_embedded: AtomicBool,
    /// Parameter changes the plugin reported (output events: typically edits in its GUI),
    /// waiting for the UI. Bounded by `EDIT_CAP`; the audio thread only `try_lock`s it.
    pub edits: Mutex<Vec<(u32, f64)>>,
    /// The timers and descriptors the plugin registered (`clap.timer-support`,
    /// `clap.posix-fd-support`), serviced by the editor's `idle` on the main thread.
    #[cfg(all(unix, not(target_os = "macos")))]
    pub run_loop: super::run_loop::RunLoop,
}

impl Default for HostState {
    fn default() -> Self {
        HostState {
            restart: AtomicBool::new(false),
            process: AtomicBool::new(false),
            callback: AtomicBool::new(false),
            latency_changed: AtomicBool::new(false),
            params_rescan: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
            gui_closed: AtomicBool::new(false),
            gui_destroyed: AtomicBool::new(false),
            gui_show: AtomicBool::new(false),
            gui_hide: AtomicBool::new(false),
            gui_resize: AtomicU64::new(0),
            gui_window: AtomicPtr::new(std::ptr::null_mut()),
            gui_embedded: AtomicBool::new(false),
            edits: Mutex::new(Vec::with_capacity(EDIT_CAP)),
            #[cfg(all(unix, not(target_os = "macos")))]
            run_loop: super::run_loop::RunLoop::default(),
        }
    }
}

/// SAFETY contract: `host` is null or one of our `clap_host` structs, whose `host_data` points
/// to the `HostState` owned by the same `Instance`.
unsafe fn state<'a>(host: *const clap_host) -> Option<&'a HostState> {
    if host.is_null() {
        return None;
    }
    // SAFETY: non-null host created by `Bundle::instantiate` (contract above).
    let data = unsafe { (*host).host_data } as *const HostState;
    // SAFETY: `host_data` points to the boxed `HostState`, alive as long as the instance.
    unsafe { data.as_ref() }
}

pub(super) unsafe extern "C" fn host_request_restart(host: *const clap_host) {
    // SAFETY: the plugin passes back the host pointer we gave it.
    if let Some(s) = unsafe { state(host) } {
        s.restart.store(true, Ordering::Relaxed);
    }
}

pub(super) unsafe extern "C" fn host_request_process(host: *const clap_host) {
    // SAFETY: the plugin passes back the host pointer we gave it.
    if let Some(s) = unsafe { state(host) } {
        s.process.store(true, Ordering::Relaxed);
    }
}

pub(super) unsafe extern "C" fn host_request_callback(host: *const clap_host) {
    // SAFETY: the plugin passes back the host pointer we gave it.
    if let Some(s) = unsafe { state(host) } {
        s.callback.store(true, Ordering::Relaxed);
    }
}

unsafe extern "C" fn host_log(_host: *const clap_host, severity: clap_log_severity, msg: *const c_char) {
    // SAFETY: CLAP passes a NUL-terminated message (or null, handled).
    let m = unsafe { read_cstr(msg) }.unwrap_or_default();
    match severity {
        CLAP_LOG_ERROR | CLAP_LOG_FATAL => log::error!("clap plugin: {m}"),
        CLAP_LOG_WARNING => log::warn!("clap plugin: {m}"),
        _ => log::debug!("clap plugin: {m}"),
    }
}

unsafe extern "C" fn host_params_rescan(host: *const clap_host, _flags: clap_param_rescan_flags) {
    // SAFETY: the plugin passes back the host pointer we gave it.
    if let Some(s) = unsafe { state(host) } {
        s.params_rescan.store(true, Ordering::Relaxed);
    }
}

unsafe extern "C" fn host_params_clear(_host: *const clap_host, _id: clap_id, _flags: clap_param_clear_flags) {}

unsafe extern "C" fn host_params_request_flush(host: *const clap_host) {
    // SAFETY: the plugin passes back the host pointer we gave it.
    if let Some(s) = unsafe { state(host) } {
        s.process.store(true, Ordering::Relaxed);
    }
}

unsafe extern "C" fn host_latency_changed(host: *const clap_host) {
    // SAFETY: the plugin passes back the host pointer we gave it.
    if let Some(s) = unsafe { state(host) } {
        s.latency_changed.store(true, Ordering::Relaxed);
    }
}

unsafe extern "C" fn host_state_mark_dirty(host: *const clap_host) {
    // SAFETY: the plugin passes back the host pointer we gave it.
    if let Some(s) = unsafe { state(host) } {
        s.dirty.store(true, Ordering::Relaxed);
    }
}

unsafe extern "C" fn host_gui_resize_hints_changed(_host: *const clap_host) {}

unsafe extern "C" fn host_gui_request_resize(host: *const clap_host, width: u32, height: u32) -> bool {
    // Only an embedded editor's host window can be resized by the host — a floating editor's
    // window belongs to the plugin, which resizes it itself. An accepted size is applied by
    // the editor's `idle` on the main thread.
    // SAFETY: the plugin passes back the host pointer we gave it.
    match unsafe { state(host) } {
        Some(s) if width > 0 && width <= 16_384 && height > 0 && height <= 16_384 && s.gui_embedded.load(Ordering::Relaxed) => {
            let win = s.gui_window.load(Ordering::Relaxed);
            if win.is_null() {
                return false;
            }
            let exact = if super::gui::on_main_thread() {
                let (fw, fh) = super::hostwin::fit_client_at(win, f64::from(width), f64::from(height));
                if (fw, fh) != (f64::from(width), f64::from(height)) {
                    return false;
                }
                true
            } else {
                false
            };
            s.gui_resize.store((if exact { GUI_RESIZE_EXACT } else { 0 }) | (u64::from(width) << 32) | u64::from(height), Ordering::Release);
            true
        }
        _ => false,
    }
}

unsafe extern "C" fn host_gui_request_show(host: *const clap_host) -> bool {
    // SAFETY: the plugin passes back the host pointer we gave it.
    match unsafe { state(host) } {
        Some(s) => {
            s.gui_show.store(true, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

unsafe extern "C" fn host_gui_request_hide(host: *const clap_host) -> bool {
    // SAFETY: the plugin passes back the host pointer we gave it.
    match unsafe { state(host) } {
        Some(s) => {
            s.gui_hide.store(true, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

unsafe extern "C" fn host_gui_closed(host: *const clap_host, was_destroyed: bool) {
    // SAFETY: the plugin passes back the host pointer we gave it.
    if let Some(s) = unsafe { state(host) } {
        if was_destroyed {
            s.gui_destroyed.store(true, Ordering::Relaxed);
        }
        s.gui_closed.store(true, Ordering::Relaxed);
    }
}

static HOST_STATE: clap_host_state = clap_host_state { mark_dirty: Some(host_state_mark_dirty) };

static HOST_GUI: clap_host_gui = clap_host_gui {
    resize_hints_changed: Some(host_gui_resize_hints_changed),
    request_resize: Some(host_gui_request_resize),
    request_show: Some(host_gui_request_show),
    request_hide: Some(host_gui_request_hide),
    closed: Some(host_gui_closed),
};

static HOST_LOG: clap_host_log = clap_host_log { log: Some(host_log) };

static HOST_PARAMS: clap_host_params =
    clap_host_params { rescan: Some(host_params_rescan), clear: Some(host_params_clear), request_flush: Some(host_params_request_flush) };

static HOST_LATENCY: clap_host_latency = clap_host_latency { changed: Some(host_latency_changed) };

pub(super) unsafe extern "C" fn host_get_extension(_host: *const clap_host, id: *const c_char) -> *const c_void {
    if id.is_null() {
        return std::ptr::null();
    }
    // SAFETY: extension ids are NUL-terminated strings (CLAP contract); non-null checked above.
    let id = unsafe { CStr::from_ptr(id) };
    if id == CLAP_EXT_LOG {
        (&HOST_LOG as *const clap_host_log).cast()
    } else if id == CLAP_EXT_PARAMS {
        (&HOST_PARAMS as *const clap_host_params).cast()
    } else if id == CLAP_EXT_LATENCY {
        (&HOST_LATENCY as *const clap_host_latency).cast()
    } else if id == CLAP_EXT_STATE {
        (&HOST_STATE as *const clap_host_state).cast()
    } else if id == CLAP_EXT_GUI {
        (&HOST_GUI as *const clap_host_gui).cast()
    } else if let Some(ext) = run_loop_extension(id) {
        ext
    } else {
        // Everything else (thread-check, …) is unsupported: CLAP allows null.
        std::ptr::null()
    }
}

/// `clap.timer-support` and `clap.posix-fd-support`: X11 editors have no event loop of their own
/// and rely on the host's to read their display connection and to repaint.
#[cfg(all(unix, not(target_os = "macos")))]
fn run_loop_extension(id: &CStr) -> Option<*const c_void> {
    if id == CLAP_EXT_TIMER_SUPPORT {
        Some((&HOST_TIMER as *const clap_host_timer_support).cast())
    } else if id == CLAP_EXT_POSIX_FD_SUPPORT {
        Some((&HOST_FD as *const clap_host_posix_fd_support).cast())
    } else {
        None
    }
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
fn run_loop_extension(_id: &CStr) -> Option<*const c_void> {
    None
}

#[cfg(all(unix, not(target_os = "macos")))]
static HOST_TIMER: clap_host_timer_support =
    clap_host_timer_support { register_timer: Some(host_register_timer), unregister_timer: Some(host_unregister_timer) };
#[cfg(all(unix, not(target_os = "macos")))]
static HOST_FD: clap_host_posix_fd_support =
    clap_host_posix_fd_support { register_fd: Some(host_register_fd), modify_fd: Some(host_modify_fd), unregister_fd: Some(host_unregister_fd) };

#[cfg(all(unix, not(target_os = "macos")))]
unsafe extern "C" fn host_register_timer(host: *const clap_host, period_ms: u32, timer_id: *mut clap_id) -> bool {
    // SAFETY: the plugin passes back the host pointer we gave it.
    let Some(s) = (unsafe { state(host) }) else { return false };
    // SAFETY: an out-pointer from the plugin (or null, handled).
    let Some(out) = (unsafe { timer_id.as_mut() }) else { return false };
    match s.run_loop.add_timer(period_ms) {
        Some(id) => {
            *out = id;
            true
        }
        None => false,
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
unsafe extern "C" fn host_unregister_timer(host: *const clap_host, timer_id: clap_id) -> bool {
    // SAFETY: the plugin passes back the host pointer we gave it.
    unsafe { state(host) }.is_some_and(|s| s.run_loop.remove_timer(timer_id))
}

#[cfg(all(unix, not(target_os = "macos")))]
unsafe extern "C" fn host_register_fd(host: *const clap_host, fd: i32, flags: u32) -> bool {
    // SAFETY: the plugin passes back the host pointer we gave it.
    unsafe { state(host) }.is_some_and(|s| s.run_loop.add_fd(fd, flags))
}

#[cfg(all(unix, not(target_os = "macos")))]
unsafe extern "C" fn host_modify_fd(host: *const clap_host, fd: i32, flags: u32) -> bool {
    // SAFETY: the plugin passes back the host pointer we gave it.
    unsafe { state(host) }.is_some_and(|s| s.run_loop.modify_fd(fd, flags))
}

#[cfg(all(unix, not(target_os = "macos")))]
unsafe extern "C" fn host_unregister_fd(host: *const clap_host, fd: i32) -> bool {
    // SAFETY: the plugin passes back the host pointer we gave it.
    unsafe { state(host) }.is_some_and(|s| s.run_loop.remove_fd(fd))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn host_for(state: &HostState) -> clap_host {
        clap_host {
            clap_version: clap_sys::version::CLAP_VERSION,
            host_data: (state as *const HostState).cast_mut().cast::<c_void>(),
            name: c"SoundCraft test".as_ptr(),
            vendor: c"SoundCraft contributors".as_ptr(),
            url: c"https://github.com/storytold/soundcraft".as_ptr(),
            version: c"0.1.0".as_ptr(),
            get_extension: None,
            request_restart: None,
            request_process: None,
            request_callback: None,
        }
    }

    fn on_main(f: impl FnOnce() + Send + 'static) -> Result<(), String> {
        std::thread::Builder::new()
            .name("main".into())
            .spawn(f)
            .map_err(|e| e.to_string())?
            .join()
            .map_err(|_| "the test thread panicked".to_string())
    }

    #[test]
    fn a_main_thread_resize_request_is_accepted_only_when_its_exact_size_fits() {
        on_main(|| {
            let state = HostState::default();
            let win = super::super::hostwin::HostWindow::new("editor", 400.0, 300.0).unwrap();
            state.gui_window.store(win.raw(), Ordering::Relaxed);
            state.gui_embedded.store(true, Ordering::Relaxed);
            let host = host_for(&state);
            let host = &host as *const clap_host;
            // SAFETY: `host` is a live host struct whose data is `state`; both outlive the call.
            assert!(unsafe { host_gui_request_resize(host, 400, 300) });
            assert_eq!(state.gui_resize.load(Ordering::Relaxed), GUI_RESIZE_EXACT | (400u64 << 32) | 300);
            let (fw, fh) = super::super::hostwin::fit_client_at(win.raw(), 16_384.0, 16_384.0);
            let (ow, oh) = if (fw as u32) < 16_384 { (fw as u32 + 1, 1) } else { (1, fh as u32 + 1) };
            assert!(ow <= 16_384 && oh <= 16_384, "the test monitor leaves one dimension below the host cap");
            // SAFETY: as above; the rejected request must not replace the accepted one.
            assert!(!unsafe { host_gui_request_resize(host, ow, oh) });
            assert_eq!(state.gui_resize.load(Ordering::Relaxed), GUI_RESIZE_EXACT | (400u64 << 32) | 300);
            win.close();
        })
        .unwrap();
    }

    #[test]
    fn an_off_main_thread_resize_request_keeps_its_asynchronous_meaning() {
        on_main(|| {
            let state = HostState::default();
            let win = super::super::hostwin::HostWindow::new("editor", 400.0, 300.0).unwrap();
            state.gui_window.store(win.raw(), Ordering::Relaxed);
            state.gui_embedded.store(true, Ordering::Relaxed);
            let host = host_for(&state);
            let accepted = std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        // SAFETY: `host` is a live host struct whose data is `state`; both outlive the scoped thread.
                        unsafe { host_gui_request_resize(&host as *const clap_host, 9_000, 9_000) }
                    })
                    .join()
                    .unwrap()
            });
            assert!(accepted);
            assert_eq!(state.gui_resize.load(Ordering::Relaxed), (9_000u64 << 32) | 9_000);
            win.close();
        })
        .unwrap();
    }
}
